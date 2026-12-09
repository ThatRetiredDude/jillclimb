#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileError, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};

const SCRIPT: &str = "1 + 2 * 3;";

fn default_limit(resource: Resource) -> usize {
    let Limit::Finite(limit) = Policy::default().limit(resource) else {
        panic!("missing default for {resource:?}");
    };
    limit
}

fn restricted(resource: Resource, limit: usize) -> Policy {
    let mut policy = Policy::permissive();
    policy.set(resource, Limit::Finite(limit));
    policy
}

// Work and scratch costs change as the interpreter evolves. Find the first
// successful limit through the public API without depending on private layout.
fn boundary(resource: Resource, allowed: impl Fn(&Policy) -> bool) -> usize {
    let mut low = 0;
    let mut high = default_limit(resource);
    assert!(!allowed(&restricted(resource, low)), "ignored {resource:?}");
    assert!(allowed(&restricted(resource, high)));
    while high - low > 1 {
        let mid = low.midpoint(high);
        if allowed(&restricted(resource, mid)) {
            high = mid;
        } else {
            low = mid;
        }
    }
    let mut untrusted = Policy::default();
    untrusted.set(resource, Limit::Finite(low));
    assert!(!allowed(&untrusted));
    untrusted.set(resource, Limit::Finite(high));
    assert!(allowed(&untrusted));
    high
}

/// Compilation enforces each independently active quota at zero and its
/// inclusive boundary. Exhaustion must never look like a syntax error.
#[test]
fn compilation_limits() {
    let options = CompileOptions::default();
    let program = run(compile(&Local, SCRIPT, options, &Policy::default())).unwrap();
    for (resource, known) in [
        (Resource::SourceBytes, Some(SCRIPT.len())),
        (Resource::ParseWork, None),
        (Resource::CompileWork, None),
        (Resource::VerifyWork, None),
        (Resource::BytecodeBytes, Some(program.byte_len())),
        (Resource::MemoryBytes, None),
        (Resource::HostOperations, Some(1)),
    ] {
        let minimum = boundary(resource, |policy| {
            match run(compile(&Local, SCRIPT, options, policy)) {
                Ok(_) => true,
                Err(CompileError::Fault(Fault::Exhausted(exhausted))) => {
                    assert_eq!(exhausted, resource);
                    false
                }
                Err(error) => panic!("unexpected compilation failure: {error}"),
            }
        });
        if let Some(known) = known {
            assert_eq!(minimum, known, "{resource:?}");
        }
    }
}

/// Each realm enforces its own limits on a reused program. Consumed fuel
/// survives successful execution and subsequent execution attempts.
#[test]
fn execution_limits() {
    let options = CompileOptions::default();
    let program = run(compile(&Local, SCRIPT, options, &Policy::permissive())).unwrap();
    for (resource, known) in [
        (Resource::SourceBytes, Some(SCRIPT.len())),
        (Resource::BytecodeBytes, Some(program.byte_len())),
        (Resource::MemoryBytes, None),
        (Resource::Frames, Some(1)),
        (Resource::HostOperations, Some(1)),
        (Resource::Fuel, None),
    ] {
        let minimum = boundary(resource, |policy| {
            let realm = Realm::new(&Local, policy);
            let std::task::Poll::Ready(result) = jillclimb_host::poll(realm.execute(&program))
            else {
                assert!(matches!(resource, Resource::Fuel | Resource::MemoryBytes));
                return false;
            };
            match result {
                Ok(value) => {
                    assert_eq!(value, Value::Number(7.0));
                    true
                }
                Err(ExecutionError::Fault(Fault::Exhausted(exhausted))) => {
                    assert_eq!(exhausted, resource);
                    assert!(!matches!(resource, Resource::Fuel | Resource::MemoryBytes));
                    false
                }
                Err(error) => panic!("unexpected execution failure: {error}"),
            }
        });
        if let Some(known) = known {
            assert_eq!(minimum, known, "{resource:?}");
        }
        if resource == Resource::Fuel {
            let realm = Realm::new(&Local, &restricted(resource, minimum));
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
            for _ in 0..2 {
                assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
            }
        }
    }
}

/// A source larger than the untrusted default can run under the trusted
/// preset. Re-enabling just that quota rejects even the compiled artifact.
#[test]
fn trusted_large_source() {
    let limit = default_limit(Resource::SourceBytes);
    let mut source = " ".repeat(limit);
    source.push_str(SCRIPT);
    let options = CompileOptions::default();
    assert!(matches!(
        run(compile(&Local, &source, options, &Policy::default())),
        Err(CompileError::Fault(Fault::Exhausted(Resource::SourceBytes)))
    ));
    let trusted = Policy::permissive();
    let program = run(compile(&Local, &source, options, &trusted)).unwrap();
    drop(source);
    let realm = Realm::new(&Local, &trusted);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
    let limited = Realm::new(&Local, &restricted(Resource::SourceBytes, limit));
    assert!(matches!(
        run(limited.execute(&program)),
        Err(ExecutionError::Fault(Fault::Exhausted(
            Resource::SourceBytes
        )))
    ));
}
