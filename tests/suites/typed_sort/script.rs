//! Typed-array sorting through the public interpreter.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let p = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&p)).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// The default order is numeric with negative zero first and NaNs last.
/// Copying ignores an overridden constructor and preserves the element kind.
#[test]
fn numeric_order() {
    check(include_str!("script_cases/numeric_order.js"));
}

/// Wide integers compare without rounding. In-place sorting returns the
/// original view and updates exactly its byte range in the backing block.
#[test]
fn integers_and_aliases() {
    check(include_str!("script_cases/integers_and_aliases.js"));
    check(include_str!("script_cases/integers_and_aliases_2.js"));
}

/// Equal comparator results are stable. Both the call and its result's
/// number conversion can run guest code without changing collected values.
#[test]
fn stable_comparisons() {
    check(include_str!("script_cases/stable_comparisons.js"));
}

/// Sorting a shrunk tracking view writes the valid prefix. Detaching
/// the source prevents further writes and leaves a sorted copy intact.
#[test]
fn bounds_after_comparison() {
    check(include_str!("script_cases/bounds_after_comparison.js"));
    check(include_str!("script_cases/bounds_after_comparison_2.js"));
}

/// Invalid comparators and failed number conversions throw before
/// sorted values are published. Earlier guest mutations remain visible.
#[test]
fn abrupt_results() {
    check(include_str!("script_cases/abrupt_results.js"));
}

/// Suspended comparisons retain separate scratch windows on the guest
/// stack, even when sort and result coercion nest repeatedly.
#[test]
fn nested_comparisons() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(include_str!("script_cases/nested_comparisons.js"));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Re-enabling one quota rejects scratch growth and guest callbacks
/// outside the guest's catch block.
#[test]
fn scratch_limits() {
    for (resource, limit, source) in [
        (
            Resource::MemoryBytes,
            8 * 1024 * 1024,
            include_str!("script_cases/scratch_limits.js"),
        ),
        (
            Resource::Frames,
            2,
            include_str!("script_cases/scratch_limits_2.js"),
        ),
    ] {
        let mut policy = Policy::permissive();
        policy.set(resource, Limit::Finite(limit));
        let p = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        if matches!(resource, Resource::Fuel | Resource::MemoryBytes) {
            assert!(jillclimb_host::poll(realm.execute(&p)).is_pending());
            continue;
        }
        let result = run(realm.execute(&p));
        assert!(
            matches!(result, Err(ExecutionError::Fault(Fault::Exhausted(r))) if r == resource),
            "{result:?}"
        );
    }
}

/// Growth preserves the prefix outside a nonzero offset and the newly
/// created suffix. The sort only writes positions it originally read.
#[test]
fn growth_during_sort() {
    check(include_str!("script_cases/growth_during_sort.js"));
}

/// Empty and singleton input never invokes a valid comparator, and
/// a copying sort always returns a distinct view and buffer.
#[test]
fn trivial_lengths() {
    check(include_str!("script_cases/trivial_lengths.js"));
}
