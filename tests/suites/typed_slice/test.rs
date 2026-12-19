//! Slicing and construction through public bytecode execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Limit, Policy, Pristine, Realm, Resource, Value,
    ValueHandle, compile,
};
use jillclimb_host::{Local, run};

fn cases(programs: &[&str]) {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in programs {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy))
                .unwrap_or_else(|error| panic!("{source} {error:?}"));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source} {error:?}")),
                Value::Boolean(true),
                "{source}"
            );
        }
    }
}

/// The start and end conversions precede both getters. The new typed
/// array can have a different numeric element kind and extra elements.
#[test]
fn constructor_effects() {
    cases(&[
        include_str!("cases/constructor_effects.js"),
        include_str!("cases/constructor_effects_2.js"),
        include_str!("cases/constructor_effects_3.js"),
    ]);
}

/// Custom constructors cannot substitute plain objects, incompatible
/// content types, invalid views, or a short copy.
#[test]
fn rejected_results() {
    cases(&[
        include_str!("cases/rejected_results.js"),
        include_str!("cases/rejected_results_2.js"),
    ]);
}

/// Invalid receivers stop before argument coercion. Invalid bounds stop
/// before species lookup even when a conversion runs guest code.
#[test]
fn abrupt_bounds() {
    cases(&[include_str!("cases/abrupt_bounds.js")]);
}

/// Every fuel cut during conversion of two primitive bounds parks execution. Only the fully funded call throws the guest `TypeError`.
#[test]
fn conversion_fuel() {
    for policy in [Policy::default(), Policy::permissive()] {
        let setup = run(compile(
            &Local,
            include_str!("cases/conversion_fuel.js"),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        let template = run(Pristine::new(&Local, &policy)).unwrap();
        let prepare = |limits: &Policy| {
            let realm = Realm::from_template(&Local, limits, &template);
            let Some(method) = run(realm.execute_object(&setup)).unwrap() else {
                panic!("expected a bound slice method");
            };
            (realm, method)
        };
        let type_error = |realm: &Realm<'_, Local>, method| {
            let result = run(realm.call(method, ValueHandle::Undefined, &[]));
            let Err(ExecutionError::Exception(error)) = result else {
                panic!("invalid end returned {result:?}");
            };
            assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Type));
        };
        let (live, method) = prepare(&policy);
        let before = live.used(Resource::Fuel).unwrap();
        type_error(&live, method);
        let after = live.used(Resource::Fuel).unwrap();
        assert!(after > before);
        let mut restricted = policy.clone();
        for limit in before..after {
            restricted.set(Resource::Fuel, Limit::Finite(limit));
            let (realm, method) = prepare(&restricted);
            let result = jillclimb_host::poll(realm.call(method, ValueHandle::Undefined, &[]));
            assert!(
                result.is_pending(),
                "fuel {limit}/{after} returned {result:?}"
            );
        }
        restricted.set(Resource::Fuel, Limit::Finite(after));
        let (realm, method) = prepare(&restricted);
        type_error(&realm, method);
    }
}

/// Resize in a custom constructor changes the readable range. Nonempty
/// copies revalidate the whole source after construction.
#[test]
fn current_bounds() {
    cases(&[
        include_str!("cases/current_bounds.js"),
        include_str!("cases/current_bounds_2.js"),
        include_str!("cases/current_bounds_3.js"),
        include_str!("cases/current_bounds_4.js"),
    ]);
}

/// Slice uses the original count for species validation even after coercion
/// shrinks the source. A nested tracking view and the copy use fresh bounds.
#[test]
fn nested_view_after_resize() {
    cases(&[
        include_str!("cases/nested_view_after_resize.js"),
        include_str!("cases/nested_view_after_resize_2.js"),
    ]);
}

/// Shrinking below the captured start can leave no readable elements.
/// The constructed result retains its identity and contents.
#[test]
fn shrink_past_start() {
    cases(&[include_str!("cases/shrink_past_start.js")]);
}

/// Equal element types preserve raw encodings. Each new read sees the
/// preceding write when a species returns overlapping storage.
#[test]
fn overlap_and_nan_bits() {
    cases(&[
        include_str!("cases/overlap_and_nan_bits.js"),
        include_str!("cases/overlap_and_nan_bits_2.js"),
        include_str!("cases/overlap_and_nan_bits_3.js"),
    ]);
}

/// A tracking subarray with no end passes two arguments. An explicit
/// end or fixed source adds a third, without imposing a minimum length.
#[test]
fn subarray_arguments() {
    cases(&[
        include_str!("cases/subarray_arguments.js"),
        include_str!("cases/subarray_arguments_2.js"),
        include_str!("cases/subarray_arguments_3.js"),
    ]);
}

/// A species can issue another slice before the outer constructor
/// returns. Each pending copy lives in the metered guest frame stack.
#[test]
fn nested_species() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            cases(&[include_str!("cases/nested_species.js")]);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Factories may choose either content type. Both species requests
/// require the source's content type, even for an empty range.
#[test]
fn factory_and_species_content() {
    cases(&[include_str!("cases/factory_and_species_content.js")]);
}

/// A nested subarray can return a short view. The outer length request
/// must still reject it before any writes or element conversion.
#[test]
fn nested_result_requirements() {
    cases(&[include_str!("cases/nested_result_requirements.js")]);
}

/// Constructor throws retain their identity. A returned fixed view is
/// rechecked after each resize, including an empty subarray request.
#[test]
fn resized_species_result() {
    cases(&[include_str!("cases/resized_species_result.js")]);
}

/// Intrinsic construction distinguishes an invalid offset from a
/// detached buffer. A successful copy survives the later transfer.
#[test]
fn intrinsic_after_coercion() {
    cases(&[include_str!("cases/intrinsic_after_coercion.js")]);
}

/// Start coercion can replace the caller's argument slot and change the
/// original end object's value. Read that object's new value exactly once.
#[test]
fn original_end_after_start() {
    cases(&[include_str!("cases/original_end_after_start.js")]);
}
