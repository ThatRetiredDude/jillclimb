//! Reflective indexed property operations through the public VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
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

/// Only valid integer keys appear present. They cannot be deleted, and
/// their descriptors expose the current element as a writable value.
#[test]
fn own_element() {
    cases(&[
        include_str!("cases/own_element.js"),
        include_str!("cases/own_element_2.js"),
        include_str!("cases/own_element_3.js"),
        include_str!("cases/own_element_4.js"),
    ]);
}

/// An invalid index discards a write through another receiver. Present
/// elements check the receiver's own descriptor before any coercion.
#[test]
fn distinct_receiver() {
    cases(&[
        include_str!("cases/distinct_receiver.js"),
        include_str!("cases/distinct_receiver_2.js"),
        include_str!("cases/distinct_receiver_3.js"),
        include_str!("cases/distinct_receiver_4.js"),
        include_str!("cases/distinct_receiver_5.js"),
    ]);
}

/// Rejected attributes and invalid indices suppress value coercion. Descriptor
/// getters themselves always run, and may change the set of valid indices.
#[test]
fn define_element() {
    cases(&[
        include_str!("cases/define_element.js"),
        include_str!("cases/define_element_2.js"),
        include_str!("cases/define_element_3.js"),
        include_str!("cases/define_element_4.js"),
    ]);
}

/// A non-numeric key observes one conversion and preserves getter receivers.
#[test]
fn ordinary_fallback() {
    cases(&[
        include_str!("cases/ordinary_fallback.js"),
        include_str!("cases/ordinary_fallback_2.js"),
    ]);
}

/// Guest recursion through descriptor getters must not grow the native stack.
#[test]
fn nested_descriptors() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            cases(&[include_str!("cases/nested_descriptors.js")]);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A view can stop accepting new properties only when integer indices
/// cannot appear or reappear through growth of its backing buffer.
#[test]
fn prevent_extensions() {
    cases(&[
        include_str!("cases/prevent_extensions.js"),
        include_str!("cases/prevent_extensions_2.js"),
        include_str!("cases/prevent_extensions_3.js"),
        include_str!("cases/prevent_extensions_4.js"),
        include_str!("cases/prevent_extensions_5.js"),
    ]);
}

/// Indexed names precede ordinary names, including hidden properties.
/// Symbols come last. Reading the key list must not invoke accessors.
#[test]
fn ordered_keys() {
    cases(&[
        include_str!("cases/ordered_keys.js"),
        include_str!("cases/ordered_keys_2.js"),
        include_str!("cases/ordered_keys_3.js"),
    ]);
}

/// Classification of numeric strings and `BigInt` property keys agrees with
/// Number spelling at the precision and exponential-notation boundaries.
#[test]
fn numeric_spelling_boundaries() {
    cases(&[
        include_str!("cases/numeric_spelling_boundaries.js"),
        include_str!("cases/numeric_spelling_boundaries_2.js"),
    ]);
}

/// An alias can invalidate an accepted write during coercion. A missing
/// index on a distinct receiver must not invoke value conversion at all.
#[test]
fn aliased_receivers() {
    cases(&[
        include_str!("cases/aliased_receivers.js"),
        include_str!("cases/aliased_receivers_2.js"),
    ]);
}

/// Protected Object enumeration reads live values without invoking a
/// getter when only descriptors or names are requested.
#[test]
fn object_enumeration() {
    cases(&[
        include_str!("cases/object_enumeration.js"),
        include_str!("cases/object_enumeration_2.js"),
    ]);
}

/// An active element rejects integrity changes after extension prevention.
/// A detached fixed view can then seal and freeze its ordinary properties.
#[test]
fn integrity_levels() {
    cases(&[
        include_str!("cases/integrity_levels.js"),
        include_str!("cases/integrity_levels_2.js"),
    ]);
}

/// A distinct exotic receiver is inspected and defined using its own
/// descriptor. Neither its set trap nor numeric conversion runs here.
#[test]
fn intercepted_receiver() {
    cases(&[
        include_str!("cases/intercepted_receiver.js"),
        include_str!("cases/intercepted_receiver_2.js"),
        include_str!("cases/intercepted_receiver_3.js"),
    ]);
}

/// A transparent receiver on the source buffer defines a typed element
/// through protected intrinsics, despite changes to public Reflect methods.
#[test]
fn trapped_alias() {
    cases(&[
        include_str!("cases/trapped_alias.js"),
        include_str!("cases/trapped_alias_2.js"),
    ]);
}

/// Each immutable index is enumerable but read-only. Equivalent
/// definitions preserve its bits without converting the proposed value.
#[test]
fn immutable_descriptors() {
    cases(&[
        include_str!("cases/immutable_descriptors.js"),
        include_str!("cases/immutable_descriptors_2.js"),
        include_str!("cases/immutable_descriptors_3.js"),
    ]);
}

/// Immutable Set rejects missing numeric indices before coercion
/// and before inspecting a distinct receiver. Named keys remain ordinary.
#[test]
fn immutable_indices() {
    cases(&[
        include_str!("cases/immutable_indices.js"),
        include_str!("cases/immutable_indices_2.js"),
        include_str!("cases/immutable_indices_3.js"),
    ]);
}

/// Bulk operations require writable storage even for an empty range.
/// Copying operations can read immutable data and produce mutable results.
#[test]
fn immutable_bulk_methods() {
    cases(&[
        include_str!("cases/immutable_bulk_methods.js"),
        include_str!("cases/immutable_bulk_methods_2.js"),
        include_str!("cases/immutable_bulk_methods_3.js"),
    ]);
}

/// Custom constructors returning immutable storage must fail before
/// array-like reads, even when a static factory requests no items.
#[test]
fn immutable_static_result() {
    cases(&[include_str!("cases/immutable_static_result.js")]);
}

/// Proxy traps cannot report a different value or hide a
/// non-configurable integer index on immutable storage.
#[test]
fn immutable_trap_invariants() {
    cases(&[include_str!("cases/immutable_trap_invariants.js")]);
}

/// Proxy fields are read in order on both paths. Only an element coerces
/// the value, after the last field, even if conversion calls two methods.
#[test]
fn intercepted_descriptor() {
    cases(&[include_str!("cases/intercepted_descriptor.js")]);
}

/// Invalid accessors stop the read early. A mixed descriptor still reads
/// its final field, whose own exception takes precedence. No write occurs.
#[test]
fn invalid_element_descriptor() {
    cases(&[include_str!("cases/invalid_element_descriptor.js")]);
}

/// The last descriptor trap can remove or recreate the addressed element.
/// Its live presence decides whether conversion runs.
#[test]
fn descriptor_trap_resizes_target() {
    cases(&[include_str!("cases/descriptor_trap_resizes_target.js")]);
}

/// Ordinary and indexed fallbacks retain the original descriptor after
/// key coercion. Only omitted receivers default to the target.
#[test]
fn original_operands() {
    cases(&[include_str!("cases/original_operands.js")]);
}

/// Even a flags-only query observes descriptor conversion once per key.
/// A transparent outer proxy cannot bypass the inner handler.
#[test]
fn enumerable_trap_fields() {
    cases(&[include_str!("cases/enumerable_trap_fields.js")]);
}

/// A transparent inner proxy forwards the need to compare fixed values,
/// including the difference between a signed `BigInt` and its unsigned bits.
#[test]
fn nested_immutable_trap_invariants() {
    cases(&[include_str!("cases/nested_immutable_trap_invariants.js")]);
}
