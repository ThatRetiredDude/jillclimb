//! Public typed-array construction and factory semantics.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, ValueHandle,
    compile,
};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let script = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{e}: {source}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&script)).unwrap_or_else(|e| panic!("{e}: {source}")),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// A primitive index is converted before prototype lookup. For
/// object sources the prototype lookup precedes their observable reads.
#[test]
fn constructor_prototype_order() {
    check(include_str!("cases/constructor_prototype_order.js"));
}

/// Alignment is checked before length. A supplied object converting to
/// undefined specifies a fixed zero length, never a tracking view.
#[test]
fn buffer_coercion_order() {
    check(include_str!("cases/buffer_coercion_order.js"));
}

/// For an aligned offset, typed construction converts the supplied length
/// before checking buffer bounds. `DataView` construction checks bounds first.
#[test]
fn aligned_offsets_preserve_conversion_order() {
    check(include_str!(
        "cases/aligned_offsets_preserve_conversion_order.js"
    ));
}

/// Typed construction ignores public properties and clones raw bytes,
/// while from must observe the source's iterator getter.
#[test]
fn typed_source_slots() {
    check(include_str!("cases/typed_source_slots.js"));
}

/// Typed construction checks the content types even at length zero.
/// Static from converts each value after mapping, so empty and mapped
/// sources may cross the Number/BigInt boundary.
#[test]
fn content_type_at_conversion() {
    check(include_str!("cases/content_type_at_conversion.js"));
}

/// Static from captures the iterator's next method once and reads live
/// elements. Typed construction bypasses that method and clones first.
#[test]
fn replaced_iterator_next() {
    check(include_str!("cases/replaced_iterator_next.js"));
}

/// The factory allocates after the length getter and before the first
/// indexed getter. Only the getter's throw can reach the guest catch.
#[test]
fn factory_limit_precedes_indexed_read() {
    let source = include_str!("cases/factory_limit_precedes_indexed_read.js");
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let bytes = 2_u32 * 1024 * 1024;
    let probe = |policy: &Policy| {
        let realm = Realm::new(&Local, policy);
        let Some(f) = run(realm.execute_object(&program)).unwrap() else {
            panic!()
        };
        assert_eq!(
            run(realm.call(f, ValueHandle::Undefined, &[ValueHandle::Number(1.0)]))
                .unwrap()
                .raw(),
            Value::Boolean(true)
        );
        jillclimb_host::poll(realm.call(
            f,
            ValueHandle::Undefined,
            &[ValueHandle::Number(f64::from(bytes))],
        ))
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        assert!(matches!(
            probe(&policy),
            std::task::Poll::Ready(Ok(v)) if v.raw() == Value::Boolean(true)
        ));
        policy.set(
            Resource::MemoryBytes,
            Limit::Finite(usize::try_from(bytes).unwrap()),
        );
        assert!(probe(&policy).is_pending());
    }
}

/// All iterator steps finish before conversion starts. A value coercion
/// must not close an already exhausted iterator.
#[test]
fn construct_iterable() {
    check(include_str!("cases/construct_iterable.js"));
}

/// A non-iterable source has one length conversion and alternating
/// indexed reads and conversions. Missing Number elements become NaN.
#[test]
fn construct_array_like() {
    check(include_str!("cases/construct_array_like.js"));
}

/// Static from rejects an invalid constructor or mapper before reading
/// the iterator. Strings use their iterator when passed to from.
#[test]
fn factory_validation() {
    check(include_str!("cases/factory_validation.js"));
}

/// A custom factory sees the complete iterator length before mapping.
/// Each mapper receives the selected this and exactly two arguments.
#[test]
fn iterable_mapper_order() {
    check(include_str!("cases/iterable_mapper_order.js"));
}

/// Array-like indexing begins after construction. A user-visible
/// destination keeps prior writes if a later mapper throws.
#[test]
fn array_like_factory_effects() {
    check(include_str!("cases/array_like_factory_effects.js"));
}

/// Of validates the live view and minimum length before conversions.
/// Custom constructors may return another content type.
#[test]
fn of_constructor_result() {
    check(include_str!("cases/of_constructor_result.js"));
}

/// Nested iterator collection and conversion stay on metered guest
/// frames. A single reinstated frame quota is uncatchable.
#[test]
fn bounded_native_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/bounded_native_stack.js");
            check(source);
            let mut policy = Policy::permissive();
            let script = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            policy.set(Resource::Frames, Limit::Finite(16));
            assert!(matches!(
                run(Realm::new(&Local, &policy).execute(&script)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Static factories keep a custom alias live across length changes, even
/// when a conversion revives an index after a mapper shrinks it away.
#[test]
fn alias_revives_during_conversion() {
    check(include_str!("cases/alias_revives_during_conversion.js"));
}

/// A primitive iterator getter receives the raw primitive. The subsequent
/// array-like length and indexed getters share a single boxed receiver.
#[test]
fn primitive_source_receivers() {
    check(include_str!("cases/primitive_source_receivers.js"));
}

/// Protected iterator and prototype lookups honor proxy effects. Failed
/// iteration propagates before construction without invoking return.
#[test]
fn proxy_factory_paths() {
    check(include_str!("cases/proxy_factory_paths.raw.js"));
    check(include_str!("cases/proxy_factory_paths_2.js"));
}
