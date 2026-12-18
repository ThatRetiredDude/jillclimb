//! Observe Array factory operations through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&program))
            .unwrap_or_else(|e| panic!("{source} failed execution with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Default factories preserve values and turn absent elements into
/// own undefined properties. Strings use their code point iterator.
#[test]
fn default_arrays() {
    check(include_str!("cases/default_arrays.js"));
}

/// The iterator method is saved before construction and called afterward.
/// The iterable path passes no length to the constructor.
#[test]
fn iterable_order() {
    check(include_str!("cases/iterable_order.js"));
}

/// Array-like length is captured once. Later indexed reads observe
/// mutation. Creating each property bypasses inherited setters.
#[test]
fn indexed_order() {
    check(include_str!("cases/indexed_order.js"));
}

/// Arrow functions and their bound forms cannot construct. A bound
/// ordinary constructor receives the length following its bound arguments.
#[test]
fn custom_of() {
    check(include_str!("cases/custom_of.js"));
}

/// A non-callable mapper is rejected before looking up the iterator.
/// A mapper throw wins over an exception in the late-bound close method.
#[test]
fn mapper_exceptions() {
    check(include_str!("cases/mapper_exceptions.js"));
}

/// Failure to define an entry closes a live iterator. A throwing final
/// length setter runs only after the iterator has finished.
#[test]
fn definition_and_length() {
    check(include_str!("cases/definition_and_length.js"));
}

/// Reentrant mappers retain their own input, index and result while
/// exhausting guest frames outside exception handlers on a 128 KiB stack.
#[test]
fn nested_mappers() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = String::from(include_str!("cases/nested_mappers.js"));
            let program =
                run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
            drop(source);
            let mut limited = policy.clone();
            limited.set(Resource::Frames, Limit::Finite(32));
            let realm = Realm::new(&Local, &limited);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(395.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The first observable accessor on a boxed primitive establishes
/// its identity. Later indexed reads see that object's mutations.
#[test]
fn observable_box() {
    check(include_str!("cases/observable_box.js"));
}

/// The original Get, `DefineProperty` and Set operations preserve guest
/// order and receiver identity after public Reflect methods are replaced.
#[test]
fn proxy_factory() {
    check(include_str!("cases/proxy_factory.js"));
}

/// A strict definition failure closes an active iterator. The close
/// cannot replace either a thrown value or a rejected write error.
#[test]
fn proxy_definition_closes() {
    check(include_str!("cases/proxy_definition_closes.js"));
}

/// Typed destination elements perform numeric conversion before the
/// final strict length write. Its rejection leaves earlier writes visible.
#[test]
fn typed_destination() {
    check(include_str!("cases/typed_destination.js"));
}
