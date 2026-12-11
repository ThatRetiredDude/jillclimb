//! Negative controls for supplemental public interpreter observations.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::time::Duration;

use jillclimb_host::{Local, conformance_policy, run};
use jillclimb_interpreter::{Policy, Realm, export_cache, import_cache};
use jillclimb_subject::{
    Capability, CompileOptions, Error, ErrorKind, Fault, Grants, Observed, Resource, Subject,
};

/// A shell checkpoint runs ready reactions, including new reactions, in
/// FIFO order on the current stack. It cannot hide detached rejections.
#[test]
fn granted_job_checkpoint() {
    let engine = Subject::new().unwrap();
    let eval = |text: &str| {
        engine
            .run(Grants::default(), |realm| {
                realm.install_iterator_shell()?;
                realm.script(text)
            })
            .result
    };
    assert!(matches!(
        eval(
            r"
        const log = [];
        let buffer = new ArrayBuffer(1);
        Promise.resolve().then(() => { log.push(1); detachArrayBuffer(buffer); })
            .then(() => log.push(3));
        Promise.resolve().then(() => log.push(2));
        if (buffer.byteLength !== 1 || log.length) throw 0;
        runQueuedPromiseJobs();
        runQueuedPromiseJobs();
        log.join() === '1,2,3' && buffer.byteLength === 0
    "
        ),
        Ok(Observed::Boolean(true))
    ));
    assert!(matches!(
        eval("Promise.resolve().then(() => { throw 1 }); runQueuedPromiseJobs()"),
        Err(Error::UnhandledRejection)
    ));
    assert!(matches!(engine.script("typeof runQueuedPromiseJobs === 'undefined' && typeof detachArrayBuffer === 'undefined'"), Ok(Observed::Boolean(true))));
}

/// Only the captured local class can be used for a custom stack error.
/// Every rejection constructs an independent object even after rebinding.
#[test]
fn stack_error_identity() {
    let engine = Subject::new().unwrap();
    let Observed::Object(other) = engine.script("({})").unwrap() else {
        panic!()
    };
    let check = engine.run(Grants::default(), |realm| {
        assert!(realm.limit_calls(8, Some(&other)).is_err());
        let Observed::Object(prototype) =
            realm.script("class InternalError extends Error {}; InternalError.prototype")?
        else {
            panic!()
        };
        realm.limit_calls(8, Some(&prototype))?;
        assert!(realm.limit_calls(16, None).is_err());
        realm.script(
            r"
            const Original = InternalError;
            InternalError = RangeError;
            function recurse() { return 1 + recurse(); }
            function take() { try { recurse(); } catch (error) { return error; } }
            const a = take(), b = take();
            a !== b && a instanceof Original && b instanceof Original &&
                !(a instanceof RangeError) && a.message === 'Call stack size limit exceeded'
        ",
        )
    });
    assert!(
        matches!(check.result, Ok(Observed::Boolean(true))),
        "{check:?}"
    );
}

/// Spread calls and native calls respect the same host limit. A limit
/// error unwinds the frame and leaves the enclosing script running.
#[test]
fn bounded_call_forms() {
    let engine = Subject::new().unwrap();
    for depth in [0, 1, usize::MAX] {
        let report = engine.run(Grants::default(), |realm| {
            realm.limit_calls(depth, None)?;
            realm.script(
                r"
                function f(x) { return x; }
                let count = 0;
                try { f(...[1]); } catch (e) { if (!(e instanceof RangeError)) throw e; count++; }
                try { Number(1); } catch (e) { if (!(e instanceof RangeError)) throw e; count++; }
                count
            ",
            )
        });
        let expected = if depth == usize::MAX { 0.0 } else { 2.0 };
        assert!(
            matches!(report.result, Ok(Observed::Number(n)) if n == expected),
            "{depth}: {report:?}"
        );
    }
}

/// Dynamic depth bounds apply after syntax checking. The guest can
/// catch each rejection without changing the host's compilation grant.
#[test]
fn bounded_dynamic_sources() {
    let guest = r"
        try { eval('let ='); throw 1; }
        catch (e) { if (!(e instanceof SyntaxError)) throw e; }
        let bounded = 0;
        try { eval('let [x] = [1]'); } catch(e) { if (!(e instanceof RangeError)) throw e; bounded++; }
        try { Function('return 4'); } catch(e) { if (!(e instanceof RangeError)) throw e; bounded++; }
        bounded
    ";
    for (depth, expected) in [(0, 2.0), (usize::MAX, 0.0)] {
        let report = Subject::with_compilation_depth(depth).unwrap().run(
            Grants {
                eval: true,
                print: false,
            },
            |r| r.script(guest),
        );
        assert!(
            matches!(report.result, Ok(Observed::Number(n)) if n == expected),
            "{depth}: {report:?}"
        );
    }
}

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

/// A name alone cannot spoof an intrinsic exception. Parse work limits cannot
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
    let source = " ".repeat(1_048_577);
    assert!(matches!(
        Subject::with_parse_work(4).unwrap().script("false"),
        Err(Error::Quota(Resource::ParseWork))
    ));
    assert!(matches!(engine.script(&source), Ok(Observed::Undefined)));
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

/// Only successful settlement of the module's own evaluation can
/// produce normal completion. A rejection preserves the thrown value.
#[test]
fn module_settlement() {
    let engine = Subject::new().unwrap();
    let module = |source: &str| {
        engine
            .run(Grants::default(), |s| s.module(source, &[]))
            .result
    };
    let pending = module("await new Promise(() => {});");
    assert!(matches!(pending, Err(Error::PendingModule)), "{pending:?}");
    assert!(matches!(
        module("await 0; throw -0;"),
        Err(Error::Throw(None, Observed::Number(n))) if n.to_bits() == (-0.0_f64).to_bits()
    ));
    assert!(matches!(
        module("await Promise.reject(new RangeError());"),
        Err(Error::Throw(Some(ErrorKind::Range), Observed::Object(_)))
    ));
    assert!(matches!(module("await 42;"), Ok(Observed::Undefined)));
}

/// Static fixture cycles share live bindings. Neither an explicit
/// fixture nor the string-compilation grant allows dynamic loading.
#[test]
fn static_grant() {
    let engine = Subject::new().unwrap();
    let root = "import {read} from './child';
        export let n = 0;
        Promise.resolve().then(() => n++);
        await 0;
        if (read() !== 1) throw n;";
    let child = "import {n} from './root.mjs'; export const read = () => n;";
    let run = engine.run(Grants::default(), |s| s.module(root, &[("./child", child)]));
    assert!(matches!(run.result, Ok(Observed::Undefined)), "{run:?}");
    for eval in [false, true] {
        let run = engine.run(Grants { eval, print: false }, |s| {
            s.module(
                "await 1; try { await import('./dep.js'); } catch (e) {}",
                &[("./dep.js", "1;")],
            )
        });
        assert!(
            matches!(run.result, Err(Error::Denied(Capability::ModuleLoader))),
            "{run:?}"
        );
    }
}

/// The supplemental fixture host grants only source modules. Neither
/// granted bytes nor eval permission admit a JSON or text import.
#[test]
fn static_data_imports_stay_denied() {
    let engine = Subject::new().unwrap();
    for eval in [false, true] {
        for source in [
            "import './a.json';",
            "import './a.json' with {type:'json'};",
            "import './a.json' with {type:'text'};",
        ] {
            let run = engine.run(Grants { eval, print: false }, |s| {
                s.module(source, &[("./a.json", "true")])
            });
            assert!(
                matches!(run.result, Err(Error::Denied(Capability::ModuleLoader))),
                "{run:?}"
            );
        }
    }
}

/// Exhaustion during a resumed evaluation remains a typed, uncatchable
/// quota failure. Preserve effects up to that point and allow a fresh case.
#[test]
fn resumed_module_quota() {
    let engine = Subject::with_fuel(200_000).unwrap();
    let run = engine.run(
        Grants {
            eval: false,
            print: true,
        },
        |s| {
            let source =
                "await 1; print('ready'); try { while (true) {} } catch (e) { print('caught'); }";
            s.module(source, &[])
        },
    );
    assert!(
        matches!(run.result, Err(Error::Quota(Resource::Fuel))),
        "{run:?}"
    );
    assert_eq!(run.output, b"ready\n".map(u16::from));
    assert!(matches!(engine.script("42"), Ok(Observed::Number(42.0))));
}

/// Wall expiry cannot satisfy a negative or a late host completion.
/// Keep the raw outcome and preserve an independent infrastructure fault.
#[test]
fn expired_observations() {
    let subject = Subject::with_timeout(Duration::ZERO).unwrap();
    let options = CompileOptions::default();
    for source in ["function", "42"] {
        assert!(matches!(
            subject.parse(source, options),
            Err(Error::Timeout)
        ));
        assert!(matches!(
            subject.compile(source, options),
            Err(Error::Timeout)
        ));
    }
    let run = subject.run(Grants::default(), |session| {
        assert!(matches!(
            session.script("throw 1"),
            Err(Error::Fault(Fault::Cancelled))
        ));
        Ok(42)
    });
    assert!(matches!(run.result, Err(Error::Timeout)));
    assert!(matches!(run.withheld(), Some(Ok(42))));
    let fault = subject.run(Grants::default(), |_| {
        Err::<(), _>(Error::Fault(Fault::Capacity))
    });
    assert!(matches!(fault.result, Err(Error::Fault(Fault::Capacity))));
}

/// A module job that never completes is cancelled outside guest handlers.
/// Retain earlier output and permit the next independent request to complete.
#[test]
fn resumed_module_timeout() {
    let subject = Subject::with_timeout(Duration::from_secs(2)).unwrap();
    let run = subject.run(
        Grants {
            eval: false,
            print: true,
        },
        |session| {
            session.module(
                "import { ready } from './dep.js'; await 1; print(ready); \
             try { while (true) {} } catch (_) { print('caught'); } finally { print('late'); }",
                &[("./dep.js", "export const ready = 'ready';")],
            )
        },
    );
    assert!(matches!(run.result, Err(Error::Timeout)), "{run:?}");
    assert_eq!(run.output, b"ready\n".map(u16::from));
    assert!(matches!(
        subject.script("6 * 7"),
        Ok(Observed::Number(42.0))
    ));
}

/// A batch can identify the call that timed out and retain prior replies.
/// Returning a completed batch despite that fault cannot grant credit.
#[test]
fn timed_out_call_preserves_its_position() {
    let subject = Subject::with_timeout(Duration::from_secs(2)).unwrap();
    let run = subject.run(Grants::default(), |session| {
        let Observed::Object(callee) = session.script("(n => { while (n === 2) {} return n; })")?
        else {
            panic!("missing callable")
        };
        Ok([session.call(&callee, &[1.0]), session.call(&callee, &[2.0])])
    });
    assert!(matches!(run.result, Err(Error::Timeout)), "{run:?}");
    assert!(matches!(
        run.withheld(),
        Some(Ok([Ok(Observed::Number(1.0)), Err(Error::Timeout)]))
    ));
}

/// An unrelated pending Promise is never mistaken for a module
/// evaluation. Synchronous modules leave jobs for the caller.
#[test]
fn synchronous_module_jobs() {
    let engine = Subject::new().unwrap();
    engine
        .run(Grants::default(), |s| {
            let sync =
                "globalThis.n = 0; Promise.resolve().then(() => n++); new Promise(() => {});";
            assert!(matches!(s.module(sync, &[])?, Observed::Undefined));
            assert!(matches!(s.script("n")?, Observed::Number(0.0)));
            s.jobs()?;
            assert!(matches!(s.script("n")?, Observed::Number(1.0)));
            assert!(matches!(
                s.script("new Promise(() => {})")?,
                Observed::Object(_)
            ));
            Ok(())
        })
        .result
        .unwrap();
}

/// A detached rejection vetoes synchronous and asynchronous root throws.
/// Sharing the exact same reason never exempts the other Promise.
#[test]
fn only_the_reported_module_rejection_is_exempt() {
    let subject = Subject::new().unwrap();
    let grants = Grants {
        print: true,
        ..Grants::default()
    };
    for prefix in ["", "await 0;"] {
        for (extra, detached) in [
            ("", false),
            ("Promise.reject(reason).catch(() => {});", false),
            ("Promise.reject(reason);", true),
            ("Promise.resolve().then(() => {throw reason;});", true),
        ] {
            let source = format!(
                "{prefix} const reason = new TypeError(); {extra} print('before'); throw reason;"
            );
            let run = subject.run(grants, |s| {
                let completion = s.module(&source, &[]);
                if prefix.is_empty() {
                    s.jobs()?;
                }
                completion
            });
            assert!(run.output.iter().copied().eq("before\n".encode_utf16()));
            let original = if detached {
                assert!(
                    matches!(run.result, Err(Error::UnhandledRejection)),
                    "{run:?}"
                );
                run.withheld().unwrap()
            } else {
                assert!(run.withheld().is_none());
                &run.result
            };
            assert!(matches!(
                original,
                Err(Error::Throw(Some(ErrorKind::Type), Observed::Object(_)))
            ));
        }
    }
}

/// An ignored root cannot authorize a normal result. Its token cannot
/// authorize another realm, even when it has the same script and reason.
#[test]
fn rejected_module_token_is_session_local() {
    let subject = Subject::new().unwrap();
    let mut token = None;
    let source = "await 0; throw 7;";
    let first = subject.run(Grants::default(), |s| {
        token = s.module(source, &[]).err();
        Ok(Observed::Number(42.0))
    });
    assert!(matches!(&token, Some(Error::ModuleRejection(_))));
    assert!(matches!(first.result, Err(Error::UnhandledRejection)));
    assert!(matches!(first.withheld(), Some(Ok(Observed::Number(42.0)))));
    let second = subject.run(Grants::default(), |s| {
        assert!(matches!(
            s.module(source, &[]),
            Err(Error::ModuleRejection(_))
        ));
        Err::<(), _>(token.unwrap())
    });
    assert!(matches!(second.result, Err(Error::Setup(_))), "{second:?}");
}

/// A live observer can check the identity and kind of a module's exception.
/// Substituting even the same throw loses the proof of its origin.
#[test]
fn inspect_a_module_rejection_without_replacing_it() {
    let subject = Subject::new().unwrap();
    for forward in [true, false] {
        let run = subject.run(Grants::default(), |s| {
            let Observed::Object(equal) =
                s.script("var reason = new TypeError(); x => x === reason")?
            else {
                panic!("missing comparison function")
            };
            let error = s.module("await 0; throw reason;", &[]).unwrap_err();
            let Error::ModuleRejection(root) = &error else {
                panic!("missing module rejection {error:?}")
            };
            assert_eq!(root.kind(), Some(ErrorKind::Type));
            let Observed::Object(value) = root.value() else {
                panic!("missing thrown object")
            };
            assert!(matches!(
                s.call_object(&equal, value)?,
                Observed::Boolean(true)
            ));
            if forward {
                Err::<(), _>(error)
            } else {
                Err(Error::Throw(root.kind(), root.value().clone()))
            }
        });
        if forward {
            assert!(matches!(
                run.result,
                Err(Error::Throw(Some(ErrorKind::Type), Observed::Object(_)))
            ));
            assert!(run.withheld().is_none());
        } else {
            assert!(matches!(run.result, Err(Error::UnhandledRejection)));
        }
    }
}

/// Handlers added after an explicit checkpoint can clear a rejection.
/// An uncatchable assertion failure retains precedence and earlier effects.
#[test]
fn final_rejection_state_and_terminal_faults() {
    let subject = Subject::new().unwrap();
    let late = subject.run(Grants::default(), |s| {
        s.script("let p = Promise.reject(0);")?;
        s.jobs()?;
        s.script("p.catch(() => 0);")?;
        s.jobs()
    });
    late.result.unwrap();
    let run = subject.run(Grants::default(), |s| {
        s.install_assert()?;
        s.script("assert(true); Promise.reject(0); try {assert(false)} catch (_) {}")
    });
    assert!(matches!(run.result, Err(Error::Assertion)));
    assert!(run.withheld().is_none());
    assert_eq!(run.assertions, 1);
    let cancelled = subject.run(Grants::default(), |s| {
        s.script("Promise.reject(0)")?;
        Err::<(), _>(Error::Fault(Fault::Cancelled))
    });
    assert!(matches!(
        cancelled.result,
        Err(Error::Fault(Fault::Cancelled))
    ));
    assert!(cancelled.withheld().is_none());
}

/// One unit short, the host cancels execution without reporting a
/// completion. At the boundary, passive inspections cost no guest fuel.
#[test]
fn execution_credit_boundary() {
    let script = "let i = 0; while (i < 256) i++; i;";
    let mut low = 0;
    let mut high = 1_000_000;
    while high - low > 1 {
        let fuel = low + (high - low) / 2;
        match Subject::with_fuel(fuel).and_then(|subject| subject.script(script)) {
            Err(Error::Quota(Resource::Fuel)) => low = fuel,
            Ok(Observed::Number(256.0)) => high = fuel,
            other => panic!("unexpected fuel probe {other:?}"),
        }
    }
    let short = Subject::with_fuel(low)
        .unwrap()
        .run(Grants::default(), |s| s.script(script));
    assert!(matches!(short.result, Err(Error::Quota(Resource::Fuel))));
    assert!(short.withheld().is_none());
    let exact = Subject::with_fuel(high).unwrap().script(script).unwrap();
    assert!(matches!(exact, Observed::Number(256.0)));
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

/// A queued callback never runs implicitly to complete a success or throw.
/// Draining explicitly must reveal the callback's effects and rejection.
#[test]
fn queued_assertion_cannot_hide_behind_a_completion() {
    let subject = Subject::new().unwrap();
    let grants = Grants {
        print: true,
        ..Grants::default()
    };
    for fail in [false, true] {
        let completion = if fail { "throw -0;" } else { "-0;" };
        let script =
            format!("print(1); Promise.resolve().then(() => {{print(2); throw 3;}}); {completion}");
        for drain in [false, true] {
            let run = subject.run(grants, |s| {
                let result = s.script(&script);
                if drain {
                    s.jobs()?;
                }
                result
            });
            if drain {
                assert!(
                    matches!(run.result, Err(Error::UnhandledRejection)),
                    "{run:?}"
                );
                assert!(run.output.iter().copied().eq("1\n2\n".encode_utf16()));
            } else {
                assert!(matches!(run.result, Err(Error::ReadyJob)), "{run:?}");
                assert!(run.output.iter().copied().eq("1\n".encode_utf16()));
            }
            let raw = match run.withheld().unwrap() {
                Ok(Observed::Number(raw)) if !fail => raw,
                Err(Error::Throw(None, Observed::Number(raw))) if fail => raw,
                other => panic!("lost script completion {other:?}"),
            };
            assert_eq!(raw.to_bits(), (-0.0_f64).to_bits());
        }
    }
}

/// Work queued after inspecting a module rejection still vetoes that
/// exact exception. Dormant reactions alone do not make the queue ready.
#[test]
fn an_exempt_root_does_not_exempt_runnable_jobs() {
    let subject = Subject::new().unwrap();
    for ready in [false, true] {
        let run = subject.run(Grants::default(), |s| {
            let root = s.module("await 0; throw 7", &[]);
            assert!(matches!(root, Err(Error::ModuleRejection(_))));
            let p = if ready {
                "Promise.resolve()"
            } else {
                "new Promise(() => {})"
            };
            s.script(&format!("{p}.then(() => 0)"))?;
            root
        });
        let original = if ready {
            assert!(matches!(run.result, Err(Error::ReadyJob)), "{run:?}");
            run.withheld().unwrap()
        } else {
            assert!(run.withheld().is_none());
            &run.result
        };
        assert!(matches!(
            original,
            Err(Error::Throw(None, Observed::Number(7.0)))
        ));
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

/// Bulk buffer work exceeds the largest former profile allowance. A cached
/// program uses the receiving session's fuel and cannot bypass a hard limit.
#[test]
fn upstream_fuel_follows_the_session() {
    let source = r"
        const b = new ArrayBuffer(1, {maxByteLength: 1048576});
        const view = new Uint8Array(b);
        for (let i = 0; i < 50; i++) {
            b.resize(1048576);
            view[0]++;
            b.resize(1);
        }
        view[0];";
    let options = CompileOptions::default();
    let upstream = Subject::new().unwrap();
    let compiled = upstream.compile(source, options).unwrap();
    let cached = run(import_cache(
        &Local,
        source,
        options,
        &conformance_policy(),
        &mut export_cache(&compiled),
    ))
    .unwrap();
    let bounded = Subject::with_fuel(50_000_000).unwrap();
    for code in [&compiled, &cached] {
        let limited = bounded.run(Grants::default(), |session| session.execute(code));
        assert!(matches!(limited.result, Err(Error::Quota(Resource::Fuel))));
        let complete = upstream.run(Grants::default(), |session| session.execute(code));
        assert!(matches!(complete.result, Ok(Observed::Number(50.0))));
    }
}

/// Each kind of credit parks the same program outside its catch clause.
/// Reusing that program in an upstream realm retains no fault or authority.
#[test]
fn upstream_memory_and_fuel_are_independent() {
    let upstream = Subject::new().unwrap();
    let program = upstream
        .compile(
            r"try {
                const a = new Uint8Array(67108865);
                a[67108864] = 37;
                a[67108864];
            } catch (_) { -1; }",
            CompileOptions::default(),
        )
        .unwrap();
    for limit in [Resource::MemoryBytes, Resource::Fuel] {
        let mut policy = conformance_policy();
        policy.set(limit, Policy::default().limit(limit));
        let realm = Realm::new(&Local, &policy);
        assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
    }
    let complete = upstream.run(Grants::default(), |session| session.execute(&program));
    assert!(matches!(complete.result, Ok(Observed::Number(37.0))));
    assert!(matches!(
        upstream.script("eval('37')"),
        Err(Error::Denied(Capability::StringCompilation))
    ));
}

/// Long conformance assertions and sources still respect capability checks.
/// Zero CPU credit allows setup and prevents guest execution.
#[test]
fn profile_fuel() {
    assert!(matches!(
        Subject::with_fuel(0).unwrap().script("1"),
        Err(Error::Quota(Resource::Fuel))
    ));
    let subject = Subject::new().unwrap();
    let long = "const a = 'x'.repeat(300000), b = a + 'b';
        for (let i = 0; i < 200; ++i) if (!(a < b)) throw 1;
        3;";
    assert!(matches!(subject.script(long), Ok(Observed::Number(3.0))));
    assert!(matches!(
        subject.script("eval('1')"),
        Err(Error::Denied(Capability::StringCompilation))
    ));
    let source = " ".repeat(1_048_577);
    assert!(matches!(subject.script(&source), Ok(Observed::Undefined)));

    let bounded = Subject::with_fuel(50_000_001).unwrap();
    assert!(matches!(bounded.script("1+2"), Ok(Observed::Number(3.0))));
    assert!(matches!(
        subject.script(&format!("{}3", " ".repeat(1 << 20))),
        Ok(Observed::Number(3.0))
    ));
}
