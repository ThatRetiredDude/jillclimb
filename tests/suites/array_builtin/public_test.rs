//! Array built-ins reached through compiled JavaScript.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// A copied event queue retains its callbacks independently of edits to
/// the original. Slice also accepts the array-like arguments object.
#[test]
fn queue() {
    check(include_str!("public_cases/queue.js"));
}

/// A string contributes one own property per UTF-16 code unit. Slicing any
/// primitive allocates a fresh Array without looking up its constructor.
#[test]
fn primitive_slices() {
    check(include_str!("public_cases/primitive_slices.js"));
}

/// A strict length getter sees the same boxed receiver as the later
/// indexed read, even when length conversion invokes another guest call.
#[test]
fn slice_retains_boxed_identity() {
    check(include_str!("public_cases/slice_retains_boxed_identity.js"));
}

/// Null receivers, invalid bounds and an unrepresentable intrinsic length
/// fail in that order. No indexed getter runs before species creation.
#[test]
fn slice_abrupt_order() {
    check(include_str!("public_cases/slice_abrupt_order.js"));
}

/// Even a sloppy caller sees a `TypeError` when the species proxy rejects
/// the final length write. Earlier data property definitions remain visible.
#[test]
fn rejected_slice_length() {
    check(include_str!("public_cases/rejected_slice_length.js"));
}

/// Missing and present undefined elements differ for strict searches.
/// `SameValueZero` finds NaN. Relative indexing handles either end.
#[test]
fn searches() {
    check(include_str!("public_cases/searches.js"));
    check(include_str!("public_cases/searches_2.js"));
}

/// Generic movement reads a getter and invokes a destination setter
/// before consulting the next property. Both receive the original object.
#[test]
fn receiver() {
    check(include_str!("public_cases/receiver.js"));
}

/// A species constructor receives the requested count. The result can
/// be an ordinary object whose length setter throws after defined elements.
#[test]
fn species() {
    check(include_str!("public_cases/species.js"));
}

/// Construction reads the new target's prototype exactly once, before
/// checking an invalid sparse length, and with the genuine receiver.
#[test]
fn constructor_prototype() {
    for script in [
        include_str!("public_cases/constructor_prototype.js"),
        include_str!("public_cases/constructor_prototype_2.js"),
        include_str!("public_cases/constructor_prototype_3.js"),
    ] {
        check(script);
    }
}

/// Only a non-object prototype triggers realm lookup, where a new
/// target revoked during the property read must now be rejected.
#[test]
fn revoke_during_prototype_get() {
    check(include_str!("public_cases/revoke_during_prototype_get.js"));
}

/// A bound new target needs its underlying realm only after a
/// primitive prototype result, even if the getter revokes the target.
#[test]
fn bound_prototype_realm() {
    check(include_str!("public_cases/bound_prototype_realm.js"));
}

/// Nested protected construction preserves argument windows and the
/// prototype selected by each getter using a bounded native stack.
#[test]
fn reentrant_prototype() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(include_str!("public_cases/reentrant_prototype.js"));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// `[[Set]]` checks writability before coercion. `ArraySetLength` then uses the
/// current descriptor after both conversions, even if the first froze it.
#[test]
fn freeze_during_length_conversion() {
    check(include_str!(
        "public_cases/freeze_during_length_conversion.js"
    ));
}

/// A proxy can forward a write to a non-configurable, writable length.
/// Rejection of a later shrink throws in strict mode after partial deletion.
#[test]
fn blocked_proxy_shrink() {
    check(include_str!("public_cases/blocked_proxy_shrink.js"));
}

/// Reusing the last index after a shrink must not turn the maximum length
/// into an index, even if a second shrink leaves the length read-only.
#[test]
fn reuse_last_index() {
    check(include_str!("public_cases/reuse_last_index.js"));
}

/// A copied sort reads inherited UTF-16 indices and invokes a getter on
/// the original receiver. Later reads see its edits and materialize holes.
#[test]
fn copied_sort_of_inherited_string() {
    check(include_str!(
        "public_cases/copied_sort_of_inherited_string.js"
    ));
}

/// Slice offsets apply through the last legal array index. A getter may
/// replace a later own key with a non-enumerable inherited one.
#[test]
fn sparse_slice_with_live_prototype() {
    check(include_str!(
        "public_cases/sparse_slice_with_live_prototype.js"
    ));
}

/// Concat may write into the argument it is still reading. Earlier
/// definitions can replace a later value, and holes preserve old keys.
#[test]
fn sparse_concat_into_aliased_input() {
    check(include_str!(
        "public_cases/sparse_concat_into_aliased_input.js"
    ));
}

/// A splice result definition can install a proxy on the source chain.
/// Subsequent holes run `HasProperty` in order and preserve a thrown marker.
#[test]
fn sparse_splice_observes_new_proxy() {
    check(include_str!(
        "public_cases/sparse_splice_observes_new_proxy.js"
    ));
}

/// `ArraySetLength` rejects mismatched conversions with a fresh intrinsic
/// `RangeError` without exposing the value or coercing it again.
#[test]
fn invalid_length_diagnostic() {
    check(include_str!("public_cases/invalid_length_diagnostic.js"));
}

/// A failed final length write preserves earlier index writes, but a
/// read-only assignment must reject before converting the proposed value.
#[test]
fn length_failure_order() {
    check(include_str!("public_cases/length_failure_order.js"));
}

/// Editing and searching a newly populated array must fit on a small native stack.
#[test]
fn push_on_small_stack() {
    on_small_stack(include_str!("public_cases/push_on_small_stack.js"));
}

/// Resume a native operation after an abrupt completion from guest code.
#[test]
fn thrown_length_on_small_stack() {
    on_small_stack(include_str!("public_cases/thrown_length_on_small_stack.js"));
}

/// Resuming a removal must fit as well as an uninterrupted edit.
#[test]
fn pop_getter_on_small_stack() {
    on_small_stack(include_str!("public_cases/pop_getter_on_small_stack.js"));
}

/// Both directions of an overlapping range edit must fit on the native stack.
#[test]
fn moves_on_small_stack() {
    on_small_stack(include_str!("public_cases/moves_on_small_stack.js"));
}

/// Reentry through the length accessor must also leave room to fetch the element.
#[test]
fn pop_length_on_small_stack() {
    on_small_stack(include_str!("public_cases/pop_length_on_small_stack.js"));
}

fn on_small_stack(source: &str) {
    const STACK_BYTES: usize = 64 * 1024;
    let image = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || {
            for make_policy in [Policy::default, Policy::permissive] {
                let policy = make_policy();
                let realm = Realm::new(&Local, &policy);
                let value = run(std::pin::pin!(realm.execute(&image))).unwrap();
                assert_eq!(value, Value::Boolean(true));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
