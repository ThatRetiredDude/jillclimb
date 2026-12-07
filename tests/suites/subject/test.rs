//! Negative controls for supplemental public interpreter observations.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_subject::{
    Capability, CompileOptions, Error, ErrorKind, Grants, Observed, Resource, Subject,
};

/// Compilation alone never invokes code. A single session shares declarations,
/// and subsequent cases never inherit globals or a previous evaluation grant.
#[test]
fn fresh_realms() {
    let engine = Subject::new().unwrap();
    let options = CompileOptions::default();
    let code = engine.compile("var x = eval('42')", options).unwrap();
    assert!(matches!(
        engine.parse("let =", options),
        Err(Error::Syntax(_))
    ));
    let allowed = engine.run(
        Grants {
            eval: true,
            print: false,
        },
        |realm| {
            realm.execute(&code)?;
            realm.script("x")
        },
    );
    assert!(matches!(allowed.result.unwrap(), Observed::Number(42.0)));
    let denied = engine.run(Grants::default(), |realm| realm.execute(&code));
    assert!(matches!(
        denied.result,
        Err(Error::Denied(Capability::StringCompilation))
    ));
    assert!(matches!(
        engine.script("x"),
        Err(Error::Throw(Some(ErrorKind::Reference), _))
    ));
    assert!(matches!(
        engine.script("Date.now()"),
        Err(Error::Denied(Capability::Clock))
    ));
    assert!(matches!(
        engine.script("Math.random()"),
        Err(Error::Denied(Capability::Random))
    ));
}

/// Printed arguments undergo left-to-right string coercion. Preserve empty
/// lines, whitespace and lone surrogates, even before an uncaught throw.
#[test]
fn print_stream() {
    let engine = Subject::new().unwrap();
    let run = engine.run(Grants {print:true,eval:false}, |realm| realm.script(r#"
        print();
        var a = {toString:function () { print(1); return ' a '; }, valueOf:function () { throw 0; }};
        var b = {toString:function () { print(2); return 'b'; }};
        print(a, b, undefined, [1, 2], '\uD800');
        print('hidden', {toString:function () { throw 3; }});
    "#));
    assert!(
        matches!(run.result, Err(Error::Throw(None, Observed::Number(3.0)))),
        "{run:?}"
    );
    let mut expected: Vec<_> = "\n1\n2\n a  b undefined 1,2 ".encode_utf16().collect();
    expected.extend([0xd800, 10]);
    assert_eq!(run.output, expected);
    assert!(matches!(
        engine.script("print()"),
        Err(Error::Throw(Some(ErrorKind::Reference), _))
    ));
}

/// Host assertions must actually run, take exactly one boolean true and
/// remain terminal when a guest tries to catch their failure.
#[test]
fn assert_count() {
    let engine = Subject::new().unwrap();
    for (source, count, passed) in [
        ("assert(assert(true));", 2, true),
        ("if(false)assert(true);", 0, true),
        (
            "assert(true); try {assert(false)} catch (e) {} assert(true);",
            1,
            false,
        ),
        ("assert();", 0, false),
        ("assert(1);", 0, false),
        ("assert(true,false);", 0, false),
    ] {
        let run = engine.run(Grants::default(), |realm| {
            realm.install_assert()?;
            realm.script(source)
        });
        assert_eq!(run.assertions, count);
        if passed {
            run.result.unwrap();
        } else {
            assert!(matches!(run.result, Err(Error::Assertion)));
        }
    }
}

/// Preserve exact binary64 inputs, negative zero, non-BMP code units,
/// and full primitive `BigInt` signs and magnitudes.
#[test]
fn primitives() {
    let engine = Subject::new().unwrap();
    engine.run(Grants::default(),|realm|{
        let Observed::Object(id) = realm.script("(function (a) { return a; })")? else {
            panic!("expected callable")
        };
        for n in [-0.0, f64::from_bits(1), f64::MAX] {
            let Observed::Number(value) = realm.call(&id, &[n])? else {
                panic!("expected number")
            };
            assert_eq!(value.to_bits(), n.to_bits());
        }
        assert!(matches!(realm.script("-4294967297n")?, Observed::BigInt{negative:true,words} if words == [1,1]));
        assert!(matches!(realm.script("'🤍'")?, Observed::String(words) if words == [0xd83e,0xdd0d]));
        Ok(())
    }).result.unwrap();
}

/// A name alone cannot spoof an intrinsic exception. Source quotas cannot
/// masquerade as early errors or catchable guest exceptions.
#[test]
fn phases() {
    let engine = Subject::new().unwrap();
    assert!(matches!(
        engine.script("let foo; let foo;"),
        Err(Error::Syntax(_))
    ));
    assert!(matches!(
        engine.script("throw new SyntaxError()"),
        Err(Error::Throw(Some(ErrorKind::Syntax), _))
    ));
    assert!(matches!(
        engine.script("throw { name: 'SyntaxError' }"),
        Err(Error::Throw(None, _))
    ));
    assert!(matches!(
        engine.script(&" ".repeat(1_048_577)),
        Err(Error::Quota(Resource::SourceBytes))
    ));
}

/// Module imports use only exact, explicit fixture keys. Denied imports,
/// failed links and runtime throws are distinguishable.
#[test]
fn modules() {
    let engine = Subject::new().unwrap();
    let source = "import { x } from './a'; if (x !== 42) throw x;";
    for (name, module) in [
        ("./a", "export const x = 42;"),
        ("./b", "export const x = 42;"),
        ("./a", "export const y = 42;"),
        ("./a", "export const x = 0;"),
    ] {
        let result = engine
            .run(Grants::default(), |realm| {
                realm.module(source, &[(name, module)])
            })
            .result;
        if name == "./b" {
            assert!(matches!(
                result,
                Err(Error::Denied(Capability::ModuleLoader))
            ));
        } else if module.contains("y =") {
            assert!(matches!(result, Err(Error::Link(ErrorKind::Syntax))));
        } else if module.contains("0;") {
            assert!(matches!(
                result,
                Err(Error::Throw(None, Observed::Number(0.0)))
            ));
        } else {
            result.unwrap();
        }
    }
}

/// Promise callbacks run only at explicit checkpoints on this realm.
#[test]
fn jobs() {
    let engine = Subject::new().unwrap();
    engine
        .run(Grants::default(), |realm| {
            let initial =
                realm.script("var n = 0; Promise.resolve(1).then(function(v){n=v;}); n;")?;
            assert!(matches!(initial, Observed::Number(0.0)));
            realm.jobs()?;
            assert!(matches!(realm.script("n")?, Observed::Number(1.0)));
            Ok(())
        })
        .result
        .unwrap();
}

/// Script completion precedes the detached inner job. A failing host
/// assertion in that job bypasses both guest exception handlers.
#[test]
fn detached_job_assertions() {
    let engine = Subject::new().unwrap();
    let code = engine
        .compile(
            r#"
            var calls = 0;
            Promise.resolve().then(() => {
                assert(++calls === 1);
                Promise.resolve().then(() => {
                    try { assert(condition); }
                    catch (e) { assert(true); }
                    calls++;
                }).catch(() => assert(true));
            });
            calls;
            "#,
            CompileOptions::default(),
        )
        .unwrap();
    for condition in [false, true] {
        let run = engine.run(Grants::default(), |session| {
            session.install_assert()?;
            session.script(&format!("var condition = {condition};"))?;
            assert!(matches!(session.execute(&code)?, Observed::Number(0.0)));
            session.jobs()?;
            session.script("calls")
        });
        if condition {
            assert_eq!(run.assertions, 2);
            assert!(matches!(run.result, Ok(Observed::Number(2.0))), "{run:?}");
        } else {
            assert_eq!(run.assertions, 1);
            assert!(matches!(run.result, Err(Error::Assertion)), "{run:?}");
        }
    }
}

/// Reusing compiled code cannot transfer an eval grant between realms.
/// Denial in a continuation escapes guest catch and rejection handlers.
#[test]
fn job_uses_current_eval_grant() {
    let engine = Subject::new().unwrap();
    let code = engine
        .compile(
            r#"
            var answer = 0;
            Promise.resolve().then(() => {
                try { answer = eval('21 * 2'); }
                catch (e) { answer = -1; }
            }).catch(() => { answer = -2; });
            answer;
            "#,
            CompileOptions::default(),
        )
        .unwrap();
    for eval in [true, false, true] {
        let run = engine.run(Grants { eval, print: false }, |session| {
            assert!(matches!(session.execute(&code)?, Observed::Number(0.0)));
            session.jobs()?;
            session.script("answer")
        });
        if eval {
            assert!(matches!(run.result, Ok(Observed::Number(42.0))), "{run:?}");
        } else {
            assert!(
                matches!(
                    run.result,
                    Err(Error::Denied(Capability::StringCompilation))
                ),
                "{run:?}"
            );
        }
    }
}

/// Branded throws can be inspected by a guest function without replaying
/// their effects. No handle remains callable or passable in a new realm.
#[test]
fn object_scope() {
    let engine = Subject::new().unwrap();
    let source = "(e => e.message)";
    let Observed::Object(stale) = engine.script(source).unwrap() else {
        panic!("expected guest function")
    };
    engine.run(Grants::default(),|realm|{
        let Observed::Object(local) = realm.script(source)? else {
            panic!("expected guest function")
        };
        let Err(Error::Throw(Some(ErrorKind::Range),Observed::Object(thrown))) = realm.script("throw new RangeError('example');") else {
            panic!("expected branded error")
        };
        assert!(matches!(realm.call(&stale,&[]),Err(Error::Setup(_))));
        assert!(matches!(realm.call_object(&local,&stale),Err(Error::Setup(_))));
        assert!(matches!(realm.call_object(&local,&thrown)?, Observed::String(units) if units.iter().copied().eq("example".encode_utf16())));
        Ok(())
    }).result.unwrap();
}

/// Streaming shells preserve the prefix preceding a nested or throwing
/// coercion. No separator appears for an argument whose conversion failed.
#[test]
fn streaming() {
    let engine = Subject::new().unwrap();
    let run = engine.run(Grants::default(), |session| {
        session.install_streaming_print()?;
        session.script(
            "print(); print('a', {toString(){print('b'); return 'c';}}); print('d', Symbol());",
        )
    });
    assert!(
        matches!(run.result, Err(Error::Throw(Some(ErrorKind::Type), _))),
        "{run:?}"
    );
    assert!(
        run.output.iter().copied().eq("\nab\n c\nd".encode_utf16()),
        "{run:?}"
    );
}

/// A full transcript is valid. One extra newline hits the host cap
/// outside guest catch blocks without dropping earlier output.
#[test]
fn transcript_limit() {
    let engine = Subject::new().unwrap();
    let run = engine.run(
        Grants {
            print: true,
            eval: false,
        },
        |realm| {
            realm.script("var row = 'x'.repeat(32767); for (var i=0; i<32; i++) print(row);")?;
            realm.script("try {print();} catch(e) {}")
        },
    );
    assert!(
        matches!(run.result, Err(Error::OutputLimit)),
        "{:?}",
        run.result
    );
    assert_eq!(run.output.len(), 1 << 20);
    assert!(
        run.output
            .as_chunks::<32768>()
            .0
            .iter()
            .all(|row| row[32767] == 10 && row[..32767].iter().all(|&unit| unit == 120))
    );
}

/// Only reached fixtures are compiled. A bad dependency is a link
/// error while path escapes and ambiguous fixture identities fail setup.
#[test]
fn reached_fixtures() {
    let engine = Subject::new().unwrap();
    let fixtures = [("./unused.js", "export const = ;")];
    engine
        .run(Grants::default(), |s| s.module("", &fixtures))
        .result
        .unwrap();
    let run = engine.run(Grants::default(), |s| {
        s.module("import './unused.js';", &fixtures)
    });
    assert!(matches!(run.result, Err(Error::Link(ErrorKind::Syntax))));
    for names in [["./x", "./x"], ["./x", "./../y"], ["./root.mjs", "./y"]] {
        let run = engine.run(Grants::default(), |s| {
            s.module("let =", &names.map(|name| (name, "")))
        });
        assert!(matches!(run.result, Err(Error::Setup(_))));
    }
}

/// A failure in a host-supplied helper must not impersonate a syntax
/// error or a guest throw in the subsequent upstream script.
#[test]
fn failed_prelude() {
    let engine = Subject::new().unwrap();
    let run = engine.run(Grants::default(), |realm| {
        realm.script("const print = 1;")?;
        realm.install_streaming_print()
    });
    assert!(matches!(run.result, Err(Error::Setup(_))), "{run:?}");
}

/// Larger reviewed profiles still have a finite fuel ceiling and unchanged
/// source limits and capabilities. Zero is a real limit during setup.
#[test]
fn profile_fuel() {
    assert!(matches!(
        Subject::with_fuel(0),
        Err(Error::Quota(Resource::Fuel))
    ));
    assert!(matches!(
        Subject::with_fuel(50_000_001),
        Err(Error::Setup(_))
    ));
    let subject = Subject::with_fuel(50_000_000).unwrap();
    assert!(matches!(subject.script("1+2"), Ok(Observed::Number(3.0))));
    assert!(matches!(
        subject.script("eval('1')"),
        Err(Error::Denied(Capability::StringCompilation))
    ));
    assert!(matches!(
        subject.script(&" ".repeat(1_048_577)),
        Err(Error::Quota(Resource::SourceBytes))
    ));
}
