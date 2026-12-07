//! An idle snapshot can retain a generator inside a dynamic import operand.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ExecutionError, Fault, Policy, Program, Realm, Value, compile,
    export_cache, import_cache,
};
use jillclimb_snapshot_examples::{Encoding, Output};

const NO_LOADER: Fault<TryReserveError> = Fault::MissingCapability(Capability::ModuleLoader);
const CALLS: [(Fault<TryReserveError>, &str); 5] = [
    (NO_LOADER, "import((yield 5, spec))"),
    (NO_LOADER, "import(spec, (yield 5, {}))"),
    (Fault::Unsupported, "import.source((yield 5, spec))"),
    (Fault::Unsupported, "import.defer((yield 5, spec))"),
    (Fault::Unsupported, "import.defer(spec, (yield 5, {}))"),
];

#[derive(Clone, Copy)]
enum Resume {
    Return,
    Throw,
    Next,
}

impl Resume {
    fn source(self, call: &str) -> String {
        let method = match self {
            Self::Return => "return",
            Self::Throw => "throw",
            Self::Next => "next",
        };
        format!(
            r"
            let trace = 0;
            const marker = {{}};
            const spec = {{ toString() {{ trace = trace * 10 + 4; return 'dep'; }} }};
            function* load() {{
                try {{ return {call}; }}
                catch (e) {{ trace = trace * 10 + 1; return e; }}
                finally {{ trace = trace * 10 + 2; }}
            }}
            const it = load(), first = it.next();
            Promise.resolve().then(() => {{
                const result = it.{method}(marker);
                if (result.done && result.value === marker) trace = trace * 10 + 3;
            }});
            !first.done && first.value === 5 && trace === 0
        "
        )
    }

    fn check(
        self,
        realm: &Realm<'_, Local>,
        failure: &Fault<TryReserveError>,
        read: &Program<Vec<u8>>,
    ) {
        let job = run(realm.run_next_job());
        let trace = match self {
            Self::Return => 23.0,
            Self::Throw => 123.0,
            Self::Next => {
                let Err(ExecutionError::Fault(error)) = job else {
                    panic!("expected a terminal import failure, got {job:?}");
                };
                assert_eq!(&error, failure);
                return;
            }
        };
        assert!(job.unwrap());
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(run(realm.execute(read)).unwrap(), Value::Number(trace));
    }
}

/// Abrupt argument completion skips coercion and loading, preserving the
/// thrown or returned object's identity. Normal resumption reaches the
/// phase-specific host boundary even inside a catch and a queued reaction.
#[test]
fn resume_import_operand() {
    let options = CompileOptions::default();
    let defaults = Policy::default();
    let read = run(compile(&Local, "trace", options, &defaults)).unwrap();
    for (failure, call) in CALLS {
        for resume in [Resume::Return, Resume::Throw, Resume::Next] {
            let source = resume.source(call);
            let code = run(compile(&Local, &source, options, &defaults)).unwrap();
            let cached = run(import_cache(
                &Local,
                &source,
                options,
                &defaults,
                &mut export_cache(&code),
            ))
            .unwrap();
            drop(source);
            for policy in [&defaults, &Policy::permissive()] {
                for program in [&code, &cached] {
                    let realm = Realm::new(&Local, policy);
                    assert_eq!(run(realm.execute(program)).unwrap(), Value::Boolean(true));
                    for encoding in [Encoding::Fixed, Encoding::Varint] {
                        let mut output = Output::new(encoding);
                        let checkpoint = realm.snapshot(&mut output).unwrap();
                        let restored = run(Realm::restore(
                            &Local,
                            policy,
                            &checkpoint,
                            &mut output.input(),
                        ))
                        .unwrap();
                        resume.check(&restored, &failure, &read);
                    }
                    resume.check(&realm, &failure, &read);
                }
            }
        }
    }
}
