//! Property effects observed through the embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

/// Key conversion occurs once at the correct point relative to RHS and
/// property initializers. Guest exceptions unwind to the source instruction.
#[test]
fn ordering() {
    let policy = Policy::default();
    for source in [
        include_str!("cases/ordering.raw.js"),
        include_str!("cases/ordering_2.raw.js"),
        include_str!("cases/ordering_3.js"),
        include_str!("cases/ordering_4.raw.js"),
        include_str!("cases/ordering_5.js"),
        include_str!("cases/ordering_6.js"),
        include_str!("cases/ordering_7.js"),
        include_str!("cases/ordering_8.js"),
        include_str!("cases/ordering_9.js"),
        include_str!("cases/ordering_10.js"),
        include_str!("cases/ordering_11.js"),
        include_str!("cases/ordering_12.js"),
        include_str!("cases/ordering_13.js"),
        include_str!("cases/ordering_14.js"),
        include_str!("cases/ordering_15.js"),
        include_str!("cases/ordering_16.js"),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
        let realm = Realm::new(&Local, &policy);
        let result =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Recursive guest property conversions use explicit frames on a small
/// native stack. Exhaustion cannot enter the guest catch handler.
#[test]
fn property_frames() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/property_frames.js");
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut limited = Policy::permissive();
            limited.set(Resource::Frames, Limit::Finite(1040));
            let realm = Realm::new(&Local, &limited);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
            limited.set(Resource::Frames, Limit::Finite(1041));
            for policy in [&limited, &Policy::permissive()] {
                let realm = Realm::new(&Local, policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Sloppy block functions can publish their alias through an existing
/// global setter, even when the accessor came from a previous program.
#[test]
fn block_function_setter() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for source in [
        include_str!("cases/block_function_setter.js"),
        include_str!("cases/block_function_setter_2.js"),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A block function's global binding is already selected. Only the
/// assignment checks presence and calls the inherited setter trap.
#[test]
fn block_function_proxy() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for source in [
        include_str!("cases/block_function_proxy.js"),
        include_str!("cases/block_function_proxy_2.js"),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Delete is an own-property operation. Key hooks run once and can
/// change the property before deletion. Accessors are never invoked.
#[test]
fn deletion() {
    let policy = Policy::default();
    for source in [
        include_str!("cases/deletion.js"),
        include_str!("cases/deletion_2.js"),
        include_str!("cases/deletion_3.js"),
        include_str!("cases/deletion_4.js"),
        include_str!("cases/deletion_5.js"),
        include_str!("cases/deletion_6.js"),
        include_str!("cases/deletion_7.js"),
        include_str!("cases/deletion_8.js"),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
        let result = run(Realm::new(&Local, &policy).execute(&program))
            .unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Intercepted references preserve keys, their conversion order and the
/// actual receiver even if guest code overwrites public Reflect methods.
#[test]
fn proxy_references() {
    for source in [
        include_str!("cases/proxy_references.js"),
        include_str!("cases/proxy_references_2.js"),
        include_str!("cases/proxy_references_3.raw.js"),
        include_str!("cases/proxy_references_4.js"),
        include_str!("cases/proxy_references_5.js"),
        include_str!("cases/proxy_references_6.js"),
    ] {
        let program = run(compile(
            &Local,
            source,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap_or_else(|error| panic!("{source} failed compilation with {error}"));
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            let value = run(realm.execute(&program))
                .unwrap_or_else(|error| panic!("{source} failed with {error}"));
            assert_eq!(value, Value::Boolean(true), "{source}");
        }
    }
}

/// Forwarding through many proxies consumes guest frames on a bounded
/// native stack. A guest catch cannot swallow frame exhaustion.
#[test]
fn proxy_frames() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/proxy_frames.js");
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut policy = Policy::permissive();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(64));
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
