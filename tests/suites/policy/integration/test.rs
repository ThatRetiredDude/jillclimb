#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileError, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_host::{Local, run};

const SCRIPT: &str = include_str!("cases/script.js");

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
    for resource in [
        Resource::ParseWork,
        Resource::CompileWork,
        Resource::VerifyWork,
        Resource::MemoryBytes,
    ] {
        boundary(resource, |policy| {
            match run(compile(&Local, SCRIPT, options, policy)) {
                Ok(_) => true,
                Err(CompileError::Fault(Fault::Exhausted(exhausted))) => {
                    assert_eq!(exhausted, resource);
                    false
                }
                Err(error) => panic!("unexpected compilation failure: {error}"),
            }
        });
    }
}

/// Each realm enforces its own limits on a reused program. Consumed fuel
/// survives successful execution and subsequent execution attempts.
#[test]
fn execution_limits() {
    let options = CompileOptions::default();
    let program = run(compile(&Local, SCRIPT, options, &Policy::permissive())).unwrap();
    for (resource, known) in [
        (Resource::MemoryBytes, None),
        (Resource::Frames, Some(1)),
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

/// Source exceeding one MiB runs whenever the host grants enough work and
/// storage. Executing verified code does not require parsing it again.
#[test]
fn large_source() {
    let mut source = " ".repeat(1 << 20);
    source.push_str(SCRIPT);
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &restricted(Resource::ParseWork, 0));
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
    }
}

/// Reading usage is free, reports cumulative fuel and excludes released frames.
#[test]
fn idle_usage() {
    let policy = Policy::bounded();
    let program = run(compile(&Local, SCRIPT, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    let mut spent = 0;
    for _ in 0..2 {
        assert_eq!(realm.used(Resource::Fuel).unwrap(), spent);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
        let fuel = realm.used(Resource::Fuel).unwrap();
        assert!(fuel > spent);
        assert_eq!(realm.used(Resource::Frames).unwrap(), 0);
        spent = fuel;
    }
}
