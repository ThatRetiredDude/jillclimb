//! Negative controls for supplemental public interpreter observations.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::time::Duration;

use jillclimb::{Policy, Realm, export_cache, import_cache};
use jillclimb_host::{Local, conformance_policy, run};
use jillclimb_subject::{
    Capability, CompileOptions, Error, ErrorKind, Fault, Grants, Observed, Resource, Subject,
};

/// Supplemental realms obey the same guest contract as the primary worker.
#[test]
fn shared_language_behavior() {
    let subject = Subject::new().unwrap();
    let source = std::fs::read_to_string("tests/conformance/host/behavior.js").unwrap();
    let result = subject.script(&source);
    assert!(matches!(result, Ok(Observed::Boolean(true))), "{result:?}");
}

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
        eval(include_str!("cases/granted_job_checkpoint.js")),
        Ok(Observed::Boolean(true))
    ));
    assert!(matches!(
        eval(include_str!("cases/granted_job_checkpoint_2.js")),
        Err(Error::UnhandledRejection)
    ));
    assert!(matches!(
        engine.script(include_str!("cases/granted_job_checkpoint_3.js")),
        Ok(Observed::Boolean(true))
    ));
}

/// Compilation alone never invokes code. A single session shares declarations,
/// and subsequent cases never inherit globals.
#[test]
fn fresh_realms() {
    let engine = Subject::new().unwrap();
    let options = CompileOptions::default();
    let code = engine
        .compile(include_str!("cases/fresh_realms.js"), options)
        .unwrap();
    assert!(matches!(
        engine.parse(include_str!("cases/fresh_realms_2.raw.js"), options),
        Err(Error::Syntax(_))
    ));
    let result = engine.run(Grants::default(), |realm| {
        realm.execute(&code)?;
        realm.script(include_str!("cases/read_x.js"))
    });
    assert!(matches!(result.result.unwrap(), Observed::Number(42.0)));
    assert!(matches!(
        engine.script(include_str!("cases/read_x.js")),
        Err(Error::Throw(Some(ErrorKind::Reference), _))
    ));
}

/// Each case starts with the same clock and random seed. Successive
/// reads in the same case advance both sources.
#[test]
fn deterministic_sources() {
    let engine = Subject::new().unwrap();
    let sample = || {
        let pair = engine
            .script(include_str!("cases/deterministic_sources.js"))
            .unwrap();
        let Observed::String(units) = pair else {
            panic!("expected a pair of random numbers")
        };
        units
    };
    assert_eq!(sample(), sample());
}

/// Printed arguments undergo left-to-right string coercion. Preserve empty
/// lines, whitespace and lone surrogates, even before an uncaught throw.
#[test]
fn print_stream() {
    let engine = Subject::new().unwrap();
    let run = engine.run(Grants { print: true }, |realm| {
        realm.script(include_str!("cases/print_stream.js"))
    });
    assert!(
        matches!(run.result, Err(Error::Throw(None, Observed::Number(3.0)))),
        "{run:?}"
    );
    let mut expected: Vec<_> = "\n1\n2\n a  b undefined 1,2 ".encode_utf16().collect();
    expected.extend([0xd800, 10]);
    assert_eq!(run.output, expected);
    assert!(matches!(
        engine.script(include_str!("cases/print_stream_2.js")),
        Err(Error::Throw(Some(ErrorKind::Reference), _))
    ));
}

/// Host assertions must actually run, take exactly one boolean true and
/// remain terminal when a guest tries to catch their failure.
#[test]
fn assert_count() {
    let engine = Subject::new().unwrap();
    for (source, count, passed) in [
        (include_str!("cases/assert_count.js"), 2, true),
        (include_str!("cases/assert_count_2.js"), 0, true),
        (include_str!("cases/assert_count_3.js"), 1, false),
        (include_str!("cases/assert_count_4.js"), 0, false),
        (include_str!("cases/assert_count_5.js"), 0, false),
        (include_str!("cases/assert_count_6.js"), 0, false),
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
        let Observed::Object(id) = realm.script(include_str!("cases/primitives.js"))? else {
            panic!("expected callable")
        };
        for n in [-0.0, f64::from_bits(1), f64::MAX] {
            let Observed::Number(value) = realm.call(&id, &[n])? else {
                panic!("expected number")
            };
            assert_eq!(value.to_bits(), n.to_bits());
        }
        assert!(matches!(realm.script(include_str!("cases/primitives_2.js"))?, Observed::BigInt{negative:true,words} if words == [1,1]));
        assert!(matches!(realm.script(include_str!("cases/primitives_3.js"))?, Observed::String(words) if words == [0xd83e,0xdd0d]));
        Ok(())
    }).result.unwrap();
}

/// A name alone cannot spoof an intrinsic exception. Parse work limits cannot
/// masquerade as early errors or catchable guest exceptions.
#[test]
fn phases() {
    let engine = Subject::new().unwrap();
    assert!(matches!(
        engine.script(include_str!("cases/phases.js")),
        Err(Error::Syntax(_))
    ));
    assert!(matches!(
        engine.script(include_str!("cases/phases_2.js")),
        Err(Error::Throw(Some(ErrorKind::Syntax), _))
    ));
    assert!(matches!(
        engine.script(include_str!("cases/phases_3.js")),
        Err(Error::Throw(None, _))
    ));
    let source = " ".repeat(1_048_577);
    assert!(matches!(
        Subject::with_parse_work(4)
            .unwrap()
            .script(include_str!("cases/phases_4.js")),
        Err(Error::Quota(Resource::ParseWork))
    ));
    assert!(matches!(engine.script(&source), Ok(Observed::Undefined)));
}

/// Module imports use only exact, explicit fixture keys. Denied imports,
/// failed links and runtime throws are distinguishable.
#[test]
fn modules() {
    let engine = Subject::new().unwrap();
    let source = include_str!("cases/modules.js");
    for (name, module) in [
        ("./a", include_str!("cases/modules_2.js")),
        ("./b", include_str!("cases/modules_2.js")),
        ("./a", include_str!("cases/modules_3.js")),
        ("./a", include_str!("cases/modules_4.js")),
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
    let pending = module(include_str!("cases/module_settlement.js"));
    assert!(matches!(pending, Err(Error::PendingModule)), "{pending:?}");
    assert!(matches!(
        module(include_str!("cases/module_settlement_2.js")),
        Err(Error::Throw(None, Observed::Number(n))) if n.to_bits() == (-0.0_f64).to_bits()
    ));
    assert!(matches!(
        module(include_str!("cases/module_settlement_3.js")),
        Err(Error::Throw(Some(ErrorKind::Range), Observed::Object(_)))
    ));
    assert!(matches!(
        module(include_str!("cases/module_settlement_4.js")),
        Ok(Observed::Undefined)
    ));
}

/// Static fixture cycles share live bindings. Neither an explicit
/// fixture nor the string-compilation grant allows dynamic loading.
#[test]
fn static_grant() {
    let engine = Subject::new().unwrap();
    let root = include_str!("cases/static_grant.js");
    let child = include_str!("cases/static_grant_2.js");
    let run = engine.run(Grants::default(), |s| s.module(root, &[("./child", child)]));
    assert!(matches!(run.result, Ok(Observed::Undefined)), "{run:?}");
    let run = engine.run(Grants::default(), |s| {
        s.module(
            include_str!("cases/static_grant_3.js"),
            &[("./dep.js", include_str!("cases/static_grant_4.js"))],
        )
    });
    assert!(
        matches!(run.result, Err(Error::Denied(Capability::ModuleLoader))),
        "{run:?}"
    );
}

/// The supplemental fixture host grants only source modules. Neither
/// granted bytes nor eval permission admit a JSON or text import.
#[test]
fn static_data_imports_stay_denied() {
    let engine = Subject::new().unwrap();
    for source in [
        include_str!("cases/static_data_imports_stay_denied.js"),
        include_str!("cases/static_data_imports_stay_denied_2.js"),
        include_str!("cases/static_data_imports_stay_denied_3.js"),
    ] {
        let run = engine.run(Grants::default(), |s| {
            s.module(
                source,
                &[(
                    "./a.json",
                    include_str!("cases/static_data_imports_stay_denied_4.js"),
                )],
            )
        });
        assert!(
            matches!(run.result, Err(Error::Denied(Capability::ModuleLoader))),
            "{run:?}"
        );
    }
}

/// Exhaustion during a resumed evaluation remains a typed, uncatchable
/// quota failure. Preserve effects up to that point and allow a fresh case.
#[test]
fn resumed_module_quota() {
    let engine = Subject::with_fuel(200_000).unwrap();
    let run = engine.run(Grants { print: true }, |s| {
        let source = include_str!("cases/resumed_module_quota.js");
        s.module(source, &[])
    });
    assert!(
        matches!(run.result, Err(Error::Quota(Resource::Fuel))),
        "{run:?}"
    );
    assert_eq!(run.output, b"ready\n".map(u16::from));
    assert!(matches!(
        engine.script(include_str!("cases/resumed_module_quota_2.js")),
        Ok(Observed::Number(42.0))
    ));
}

/// Wall expiry cannot satisfy a negative or a late host completion.
/// Keep the raw outcome and preserve an independent infrastructure fault.
#[test]
fn expired_observations() {
    let subject = Subject::with_timeout(Duration::ZERO).unwrap();
    let options = CompileOptions::default();
    for source in [
        include_str!("cases/expired_observations.raw.js"),
        include_str!("cases/resumed_module_quota_2.js"),
    ] {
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
            session.script(include_str!("cases/expired_observations_2.js")),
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
    let run = subject.run(Grants { print: true }, |session| {
        session.module(
            include_str!("cases/resumed_module_timeout.js"),
            &[(
                "./dep.js",
                include_str!("cases/resumed_module_timeout_2.js"),
            )],
        )
    });
    assert!(matches!(run.result, Err(Error::Timeout)), "{run:?}");
    assert_eq!(run.output, b"ready\n".map(u16::from));
    assert!(matches!(
        subject.script(include_str!("cases/resumed_module_timeout_3.js")),
        Ok(Observed::Number(42.0))
    ));
}

/// A batch can identify the call that timed out and retain prior replies.
/// Returning a completed batch despite that fault cannot grant credit.
#[test]
fn timed_out_call_preserves_its_position() {
    let subject = Subject::with_timeout(Duration::from_secs(2)).unwrap();
    let run = subject.run(Grants::default(), |session| {
        let Observed::Object(callee) = session.script(include_str!(
            "cases/timed_out_call_preserves_its_position.js"
        ))?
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
            let sync = include_str!("cases/synchronous_module_jobs.js");
            assert!(matches!(s.module(sync, &[])?, Observed::Undefined));
            assert!(matches!(
                s.script(include_str!("cases/read_n.js"))?,
                Observed::Number(0.0)
            ));
            s.jobs()?;
            assert!(matches!(
                s.script(include_str!("cases/read_n.js"))?,
                Observed::Number(1.0)
            ));
            assert!(matches!(
                s.script(include_str!("cases/synchronous_module_jobs_2.raw.js"))?,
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
    let grants = Grants { print: true };
    for prefix in [
        "",
        include_str!("cases/only_the_reported_module_rejection_is_exempt.js"),
    ] {
        for (extra, detached) in [
            ("", false),
            (
                include_str!("cases/only_the_reported_module_rejection_is_exempt_2.js"),
                false,
            ),
            (
                include_str!("cases/only_the_reported_module_rejection_is_exempt_3.js"),
                true,
            ),
            (
                include_str!("cases/only_the_reported_module_rejection_is_exempt_4.js"),
                true,
            ),
        ] {
            let source = format!(
                include_str!("cases/only_the_reported_module_rejection_is_exempt.js.in"),
                prefix = prefix,
                extra = extra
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
    let source = include_str!("cases/rejected_module_token_is_session_local.js");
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
            let Observed::Object(equal) = s.script(include_str!(
                "cases/inspect_a_module_rejection_without_replacing_it.js"
            ))?
            else {
                panic!("missing comparison function")
            };
            let error = s
                .module(
                    include_str!("cases/inspect_a_module_rejection_without_replacing_it_2.js"),
                    &[],
                )
                .unwrap_err();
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
        s.script(include_str!(
            "cases/final_rejection_state_and_terminal_faults.js"
        ))?;
        s.jobs()?;
        s.script(include_str!(
            "cases/final_rejection_state_and_terminal_faults_2.js"
        ))?;
        s.jobs()
    });
    late.result.unwrap();
    let run = subject.run(Grants::default(), |s| {
        s.install_assert()?;
        s.script(include_str!(
            "cases/final_rejection_state_and_terminal_faults_3.js"
        ))
    });
    assert!(matches!(run.result, Err(Error::Assertion)));
    assert!(run.withheld().is_none());
    assert_eq!(run.assertions, 1);
    let cancelled = subject.run(Grants::default(), |s| {
        s.script(include_str!(
            "cases/final_rejection_state_and_terminal_faults_4.js"
        ))?;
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
    let script = include_str!("cases/execution_credit_boundary.js");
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
            let initial = realm.script(include_str!("cases/jobs.js"))?;
            assert!(matches!(initial, Observed::Number(0.0)));
            realm.jobs()?;
            assert!(matches!(
                realm.script(include_str!("cases/read_n.js"))?,
                Observed::Number(1.0)
            ));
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
            include_str!("cases/detached_job_assertions.js"),
            CompileOptions::default(),
        )
        .unwrap();
    for condition in [false, true] {
        let run = engine.run(Grants::default(), |session| {
            session.install_assert()?;
            session.script(&format!(
                include_str!("cases/detached_job_assertions.js.in"),
                condition = condition
            ))?;
            assert!(matches!(session.execute(&code)?, Observed::Number(0.0)));
            session.jobs()?;
            session.script(include_str!("cases/read_calls.js"))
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

/// A queued callback never runs implicitly to complete a success or throw.
/// Draining explicitly must reveal the callback's effects and rejection.
#[test]
fn queued_assertion_cannot_hide_behind_a_completion() {
    let subject = Subject::new().unwrap();
    let grants = Grants { print: true };
    for fail in [false, true] {
        let completion = if fail {
            include_str!("cases/queued_assertion_cannot_hide_behind_a_completion.js")
        } else {
            include_str!("cases/queued_assertion_cannot_hide_behind_a_completion_2.js")
        };
        let script = format!(
            include_str!("cases/queued_assertion_cannot_hide_behind_a_completion.js.in"),
            completion = completion
        );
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
            let root = s.module(
                include_str!("cases/an_exempt_root_does_not_exempt_runnable_jobs.js"),
                &[],
            );
            assert!(matches!(root, Err(Error::ModuleRejection(_))));
            let p = if ready {
                include_str!("cases/an_exempt_root_does_not_exempt_runnable_jobs_2.raw.js")
            } else {
                include_str!("cases/synchronous_module_jobs_2.raw.js")
            };
            s.script(&format!(
                include_str!("cases/an_exempt_root_does_not_exempt_runnable_jobs.js.in"),
                p = p
            ))?;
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
    let source = include_str!("cases/object_scope.js");
    let Observed::Object(stale) = engine.script(source).unwrap() else {
        panic!("expected guest function")
    };
    engine.run(Grants::default(),|realm|{
        let Observed::Object(local) = realm.script(source)? else {
            panic!("expected guest function")
        };
        let Err(Error::Throw(Some(ErrorKind::Range),Observed::Object(thrown))) = realm.script(include_str!("cases/object_scope_2.js")) else {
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
        session.script(include_str!("cases/streaming.js"))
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
    let run = engine.run(Grants { print: true }, |realm| {
        realm.script(include_str!("cases/transcript_limit.js"))?;
        realm.script(include_str!("cases/transcript_limit_2.js"))
    });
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
    let fixtures = [("./unused.js", include_str!("cases/reached_fixtures.raw.js"))];
    engine
        .run(Grants::default(), |s| s.module("", &fixtures))
        .result
        .unwrap();
    let run = engine.run(Grants::default(), |s| {
        s.module(include_str!("cases/reached_fixtures_2.js"), &fixtures)
    });
    assert!(matches!(run.result, Err(Error::Link(ErrorKind::Syntax))));
    for names in [["./x", "./x"], ["./x", "./../y"], ["./root.mjs", "./y"]] {
        let run = engine.run(Grants::default(), |s| {
            s.module(
                include_str!("cases/fresh_realms_2.raw.js"),
                &names.map(|name| (name, "")),
            )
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
        realm.script(include_str!("cases/failed_prelude.js"))?;
        realm.install_streaming_print()
    });
    assert!(matches!(run.result, Err(Error::Setup(_))), "{run:?}");
}

/// Bulk buffer work exceeds the largest former profile allowance. A cached
/// program uses the receiving session's fuel and cannot bypass a hard limit.
#[test]
fn upstream_fuel_follows_the_session() {
    let source = include_str!("cases/upstream_fuel_follows_the_session.js");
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
/// Reusing that program in an upstream realm retains no fault.
#[test]
fn upstream_memory_and_fuel_are_independent() {
    let upstream = Subject::new().unwrap();
    let program = upstream
        .compile(
            include_str!("cases/upstream_memory_and_fuel_are_independent.js"),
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
}

/// Conformance tests can run long assertions and compile large sources.
/// Zero CPU credit allows setup and prevents guest execution.
#[test]
fn profile_fuel() {
    assert!(matches!(
        Subject::with_fuel(0)
            .unwrap()
            .script(include_str!("cases/profile_fuel.js")),
        Err(Error::Quota(Resource::Fuel))
    ));
    let subject = Subject::new().unwrap();
    let long = include_str!("cases/profile_fuel_2.js");
    assert!(matches!(subject.script(long), Ok(Observed::Number(3.0))));
    let source = " ".repeat(1_048_577);
    assert!(matches!(subject.script(&source), Ok(Observed::Undefined)));

    let bounded = Subject::with_fuel(50_000_001).unwrap();
    assert!(matches!(
        bounded.script(include_str!("cases/profile_fuel_3.js")),
        Ok(Observed::Number(3.0))
    ));
    assert!(matches!(
        subject.script(&format!(
            include_str!("cases/profile_fuel.js.in"),
            " ".repeat(1 << 20)
        )),
        Ok(Observed::Number(3.0))
    ));
}

/// A nested checkpoint cannot run observers ahead of a newly ready parent.
#[test]
fn module_checkpoint_parent() {
    let engine = Subject::new().unwrap();
    for checkpoint in ["", include_str!("cases/nested_checkpoint.js")] {
        let child = format!(
            include_str!("cases/checkpoint_child.js.in"),
            checkpoint = checkpoint
        );
        let run = engine.run(Grants::default(), |s| {
            s.install_iterator_shell()?;
            s.module(
                include_str!("cases/checkpoint_parent.js"),
                &[("./child", &child)],
            )?;
            s.script(include_str!("cases/checkpoint_observed.js"))
        });
        assert!(
            matches!(run.result, Ok(Observed::Boolean(true))),
            "{checkpoint}: {run:?}"
        );
    }
}

/// Dependencies reject in completion order, even during a nested drain.
#[test]
fn module_checkpoint_rejection() {
    let engine = Subject::new().unwrap();
    for checkpoint in ["", include_str!("cases/nested_checkpoint.js")] {
        let slow = format!(
            include_str!("cases/checkpoint_slow.js.in"),
            checkpoint = checkpoint
        );
        let run = engine.run(Grants::default(), |s| {
            s.install_iterator_shell()?;
            s.module(
                include_str!("cases/checkpoint_imports.js"),
                &[
                    ("./slow", &slow),
                    ("./fast", include_str!("cases/checkpoint_fast.js")),
                ],
            )
        });
        assert!(
            matches!(run.result, Err(Error::Throw(None, Observed::Number(2.0)))),
            "{checkpoint}: {run:?}"
        );
    }
}
