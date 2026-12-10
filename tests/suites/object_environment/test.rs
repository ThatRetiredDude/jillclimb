//! Object environment records through public script compilation and execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::bytecode::{Goal, Instruction, Target};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Program, Realm, Resource, Value, compile,
    export_cache, import_cache,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn check(source: &str) {
    let code = program(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&code)).unwrap_or_else(|error| panic!("{source}: {error}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Ordinary exits, handler transfers, break and continue leave the binding
/// object behind. Wrappers are fresh and nullish inputs throw a guest error.
#[test]
fn scope_depth_and_completion() {
    check(
        "let x=1, n=0; outer: for(let i=0; i<4; i++)
        with ({ x: 2 }) { n+=x; if(i===1) break outer; continue outer; }
        let obj={ x: 3 }; try {with(obj) throw x;} catch(e){n+=e+x}
        x===1 && n===8",
    );
    check(
        "let first, second; with ('xy') { first=valueOf(); second=length }
        first==='xy' && second===2",
    );
    for source in [
        "try { with(null); false } catch(e) { e instanceof TypeError }",
        "try { with(void 0); false } catch(e) { e instanceof TypeError }",
    ] {
        check(source);
    }
    let realm = Realm::new(&Local, &Policy::default());
    for (source, expected) in [
        ("7; with({}) {}", Value::Undefined),
        ("7; with({}) { 3; var x; }", Value::Number(3.0)),
    ] {
        assert_eq!(run(realm.execute(&program(source))).unwrap(), expected);
    }
}

/// Only existing names consult @@unscopables. Truthy inherited exclusions
/// hide a name, and non-object exclusion values leave it visible.
#[test]
fn inherited_exclusions() {
    check(
        "let log='', x=1, inner=Object.create({
          get [Symbol.unscopables](){
              log+=this===inner?'u':'!';
              return Object.create({get x(){ log+='b'; return 'yes' }})
          }, get x(){ throw 0 }
        });
        let result;
        with({ x: 2 }) with(inner) result=x;
        log==='ub' && result===2 && x===1",
    );
    check("let o={x:7,[Symbol.unscopables]:true};with(o) x===7");
    check("let values=12;with([]) values===12 && typeof push==='function'");
    check(
        "let o={x:1, [Symbol.unscopables]:{ x: true }};
        with(o) typeof x==='undefined' && delete x && o.x===1",
    );
}

/// Identifier calls capture their callee and receiver before arguments.
/// A direct eval with the original intrinsic still uses the lexical scope.
#[test]
fn receivers_and_direct_eval() {
    check(
        "function test() {
          let hits=0, o={ get m() { hits++; return function() { return this } } };
          with(o) { return m(delete o.m)===o && hits===1 && !('m' in o) }
        } test()",
    );
    check(
        "function test() {
          let x=1, o={x:4, eval};
          with(o) eval('x+=3');
          return x===1 && o.x===7;
        } test()",
    );
    check(
        "function test(){var x=3;let o={ x: 2 };with(o) var x=1;return x===3 && o.x===1}
        test()",
    );
}

/// Lookup captures the original target even if a later effect hides or
/// deletes it. Sloppy stores can recreate it and strict stores must throw.
#[test]
fn recheck_after_effects() {
    check(
        "let x=0, calls=0, mask={ x: false }, o={x:1,
          get [Symbol.unscopables](){ ++calls; return mask }
        };
        with(o) x+=(mask.x=true,delete o.x,8);
        calls===1 && o.x===9 && x===0",
    );
    check(
        "let x=2, o={ x: 1 }, f;
        with(o) f=function(){'use strict'; x=(delete o.x,3)};
        try { f(); false } catch(e) { e instanceof ReferenceError && x===2 && !('x' in o) }",
    );
    check(
        "let o={x:1, get [Symbol.unscopables]() { delete this.x }}, f;
        with(o) f=function(){'use strict'; return typeof x};
        try { f(); false } catch(e) { e instanceof ReferenceError }",
    );
    check(
        "let o={x:1,get [Symbol.unscopables](){ delete this.x }};
        with(o) x===undefined",
    );
}

/// Proxy traps observe `HasBinding` before exclusions and `GetBindingValue`
/// or `SetMutableBinding` retests presence. Protected operations ignore changes
/// to the public Reflect helpers.
#[test]
fn protected_methods() {
    check(
        "let log='', mask=new Proxy({}, {get(t,k){log+='b';return false}}),
          o=new Proxy({}, {
              has(t,k){if(k!=='x') return false; log+='h'; return true},
              get(t,k,r){ if(r!==o) throw 1;
                  if(k===Symbol.unscopables){log+='u';return mask}
                  log+='g'; return 1 },
              set(t,k,v,r){log+='s';return r===o && v===3},
              deleteProperty(t,k){log+='d';return false}
          });
        Reflect.get=Reflect.has=Reflect.set=Reflect.deleteProperty=()=>{throw 2};
        let ok; with(o){x+=2; ok=!delete x}
        log==='hubhghshubd' && ok",
    );
    check(
        "let n=0, x=7, o=Object.create(new Proxy({}, {
          has(){++n;return false}, get(){throw 1}
        })); with(o) x===7 && n===2",
    );
}

/// Throws in either exclusion getter, a proxy presence trap or the
/// selected property reach the source handler before RHS side effects.
#[test]
fn abrupt_resolution() {
    for object in [
        "{x:1,get [Symbol.unscopables](){throw marker}}",
        "{x:1,[Symbol.unscopables]:{get x(){throw marker}}}",
        "new Proxy({}, {has(){throw marker}})",
        "{get x(){throw marker}}",
    ] {
        check(&format!(
            "let marker={{}}, rhs=false, x=2; try {{with({object}) x+=(rhs=true);false}}
             catch(e) {{e===marker && !rhs && x===2}}"
        ));
    }
}

/// An escaped closure keeps the binding object itself. In both encodings
/// a restored alias and the uninterrupted realm see the same mutations.
#[test]
fn captured_object() {
    let policy = Policy::default();
    let source = "let x=4, o={ x: 7 }, f; with(o) f=()=>++x; f()";
    let compiled = program(source);
    let imported = run(import_cache(
        &Local,
        source,
        CompileOptions::default(),
        &policy,
        &mut export_cache(&compiled),
    ))
    .unwrap();
    let advance = program(
        "o[Symbol.unscopables]={ x: true }; let y=f();
        o[Symbol.unscopables].x=false; f()===9 && y===5 && x===5 && o.x===9",
    );
    for code in [&compiled, &imported] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(code)).unwrap(), Value::Number(8.0));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let copy = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            assert_eq!(run(copy.execute(&advance)).unwrap(), Value::Boolean(true));
        }
        assert_eq!(run(realm.execute(&advance)).unwrap(), Value::Boolean(true));
    }
}

/// Nested exclusion getters consume guest frames and never grow the native
/// stack with the nesting depth. Exhaustion cannot reach guest catch.
#[test]
fn metered_getters() {
    let code = program(
        "let n=160, target={ y: 1 }, o={x:1,get [Symbol.unscopables](){
            if (--n) with(o) x;
            else with(target) y += 2;
        }};
        try {with(o) x===1 && n===0 && target.y===3} catch(e){false}",
    );
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            for frames in [320, 321] {
                let mut limited = Policy::permissive();
                limited.set(Resource::Frames, Limit::Finite(frames));
                let realm = Realm::new(&Local, &limited);
                let result = run(std::pin::pin!(realm.execute(&code)));
                if frames == 320 {
                    assert!(matches!(
                        result,
                        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                    ));
                } else {
                    assert_eq!(result.unwrap(), Value::Boolean(true));
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Destructuring resolves each target before evaluating its default.
/// A sloppy var recreates a deleted with property. A strict write fails.
#[test]
fn destructuring_defaults_keep_the_selected_binding() {
    for pattern in [
        "{ value: x = (delete object.x, 5) } = {}",
        "[x = (delete object.x, 5)] = []",
    ] {
        check(&format!(
            "function assign() {{
                var x = 11, object = {{ x: 7 }};
                with (object) var {pattern};
                return x === 11 && object.x === 5;
             }}
             assign()"
        ));
        check(&format!(
            "let x = 11, object = {{ x: 7 }}, assign;
             with (object) assign = function() {{ 'use strict'; ({pattern}); }};
             try {{ assign(); false }}
             catch (e) {{ e instanceof ReferenceError && x === 11 && !('x' in object) }}"
        ));
    }
}

/// Test the cumulative path from a guest scope through a proxy and a
/// recursively invoked setter with a preconverted and a staged key.
#[test]
fn layered_setters() {
    // Construct the owned Send future here, then poll it on the same
    // small thread without retaining a second copy in the caller.
    fn task<'a>(
        realm: &'a Realm<'_, Local>,
        code: &'a Program<Vec<u8>>,
    ) -> impl Future<Output = Result<Value, ExecutionError<std::collections::TryReserveError>>> + Send + 'a
    {
        Box::pin(realm.execute(code))
    }
    let src = "let log=0, id=Symbol('p'), obj, proto, count=128;
      let key={toString(){return '722131'}};
      function invoke(){ with(obj){ x=1 } }
      let sink={
        get 722131(){return this[id]},
        set 722131(t){this[id]=t;log++; if(log<count)invoke()}
      };
      proto={ set x(v){if(this!==obj)throw 1; sink[key]=log+v} };
      obj=new Proxy(Object.create(proto), {});
      invoke(); log===count && sink[key]===count && sink[id]===count";
    let fresh = program(src);
    let cached = run(import_cache(
        &Local,
        src,
        CompileOptions::default(),
        &Policy::default(),
        &mut export_cache(&fresh),
    ))
    .unwrap();
    for code in [fresh, cached] {
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                for trusted in [false, true] {
                    let policy = if trusted {
                        Policy::permissive()
                    } else {
                        Policy::default()
                    };
                    let realm = Realm::new(&Local, &policy);
                    let result = run(task(&realm, &code));
                    assert_eq!(result.unwrap(), Value::Boolean(true));
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

/// All class code is strict, including inline computed names and heritage in
/// a sloppy frame. `GetBindingValue` rechecks after `@@unscopables` runs.
#[test]
fn strict_class_reads_in_sloppy_frames() {
    for body in [
        "class C { [typeof n]() {} }",
        "class C { [n]() {} }",
        "class C { [n()]() {} }",
        "class C { [n?.()]() {} }",
        "class C { [n += (effects=1)]() {} }",
        "class C { [n++]() {} }",
        "class C { [({n}).n]() {} }",
        "(class { [n]() {} })",
        "(class extends n {})",
    ] {
        check(&format!(
            "let effects=0, n=42, o={{n:1, get [Symbol.unscopables]() {{ delete this.n }} }};
             try {{ with (o) {{ {body} }} false }}
             catch (e) {{ e instanceof ReferenceError && n===42 && effects===0 && !('n' in o) }}"
        ));
    }
    check(
        "let o={n:1, get [Symbol.unscopables]() { delete this.n }};
         with(o) typeof n==='undefined'",
    );
    // An unresolvable 'typeof' still returns the string 'undefined'.
    check("with({}) {class C { [typeof n]() {} } typeof C.prototype.undefined==='function'}");
}

/// Code held by a closure must retain its stricter class reads through
/// cache import, both idle snapshot encodings and later evaluation.
#[test]
fn retained_strict_reads() {
    let source = "let o={k:1, get [Symbol.unscopables](){ delete this.k }}, f;
                  with(o) f=()=>class { [typeof k](){} };";
    let compiled = program(source);
    let probe =
        program("try { f(); false } catch (e) { e instanceof ReferenceError && !('k' in o) }");
    let policy = Policy::default();
    let cached = run(import_cache(
        &Local,
        source,
        CompileOptions::default(),
        &policy,
        &mut export_cache(&compiled),
    ))
    .unwrap();
    for code in [&compiled, &cached] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(code)).unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            assert_eq!(run(restored.execute(&probe)).unwrap(), Value::Boolean(true));
        }
        assert_eq!(run(realm.execute(&probe)).unwrap(), Value::Boolean(true));
    }
}

/// Sloppy direct eval installs a function in the variable environment while
/// its body captures the intervening binding object and lexical environment.
#[test]
fn eval_function_uses_two_environments() {
    check(
        "function f() {
           let o={n:2, get [Symbol.unscopables]() { throw 17 }};
           with (o) eval('function n(){return n}');
           delete o[Symbol.unscopables];
           return typeof n==='function' && n()===2 && o.n===2;
         } f()",
    );
}

/// Only a sloppy program needs a stronger selector. Modules keep the
/// historical selector used to compare retained and reloaded code.
#[test]
fn inherited_script_strictness_preserves_module_identity() {
    let source = "class C { [n]() {} [typeof k]() {} [m()]() {} }";
    for (goal, strict, expected) in [
        (Goal::Script, false, true),
        (Goal::Script, true, false),
        (Goal::Module, false, false),
    ] {
        let options = CompileOptions { goal, strict };
        let code = run(compile(&Local, source, options, &Policy::default())).unwrap();
        let mut seen = [false; 3];
        for pc in 0..code.layout().instructions {
            let (index, site) = match code.instruction(Target(pc)).unwrap() {
                Instruction::LoadName { strict, .. } => (0, strict),
                Instruction::TypeofName { strict, .. } => (1, strict),
                Instruction::GetResolved { strict, .. } => (2, strict),
                _ => continue,
            };
            assert_eq!(site, expected, "{goal:?} read at {pc}");
            seen[index] = true;
        }
        assert_eq!(seen, [true; 3]);
    }
}
