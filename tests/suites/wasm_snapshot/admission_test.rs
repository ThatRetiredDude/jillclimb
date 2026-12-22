//! Instance preflight binds one module and one exclusive store borrow.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// No other registration can invalidate the checked budget before entry.
#[test]
fn exclusive() {
    check(
        include_str!("admission_test_cases/exclusive.pass.rs"),
        include_str!("admission_test_cases/exclusive.fail.rs"),
    );
}

/// An unchecked module cannot replace the one whose extents fit.
#[test]
fn bound_module() {
    check(
        include_str!("admission_test_cases/exclusive.pass.rs"),
        include_str!("admission_test_cases/bound_module.fail.rs"),
    );
}

/// Another instance requires fresh admission against the changed store.
#[test]
fn single_use() {
    check(
        include_str!("admission_test_cases/exclusive.pass.rs"),
        include_str!("admission_test_cases/single_use.fail.rs"),
    );
}

/// Adapter code cannot enter with an unchecked module.
#[test]
fn preflight_required() {
    check(
        include_str!("admission_test_cases/exclusive.pass.rs"),
        include_str!("admission_test_cases/preflight_required.fail.rs"),
    );
}

/// Table counts cannot supply the extent used to preflight memory storage.
#[test]
fn separate_units() {
    check(
        include_str!("admission_test_cases/separate_units.pass.rs"),
        include_str!("admission_test_cases/separate_units.fail.rs"),
    );
}

/// The host storage interface cannot choose which operand is popped.
#[test]
fn no_host_pop() {
    check(
        include_str!("admission_test_cases/no_host_pop.pass.rs"),
        include_str!("admission_test_cases/no_host_pop.fail.rs"),
    );
}

/// Prefix validation keeps the same exclusive buffer until the single write.
#[test]
fn prepared_growth() {
    check(
        include_str!("admission_test_cases/prepared_growth.pass.rs"),
        include_str!("admission_test_cases/prepared_growth.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/prepared_growth.pass.rs"),
        include_str!("admission_test_cases/prepared_growth_2.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/prepared_growth.pass.rs"),
        include_str!("admission_test_cases/prepared_growth_3.fail.rs"),
    );
}

/// The written extent can only be validated on its original, still-live buffer.
#[test]
fn written_growth() {
    check(
        include_str!("admission_test_cases/written_growth.pass.rs"),
        include_str!("admission_test_cases/written_growth.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/written_growth.pass.rs"),
        include_str!("admission_test_cases/written_growth_2.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/written_growth.pass.rs"),
        include_str!("admission_test_cases/written_growth_3.fail.rs"),
    );
}

/// An in-place suffix writer is exclusive and can commit at most once.
#[test]
fn single_use_growth() {
    check(
        include_str!("admission_test_cases/single_use_growth.pass.rs"),
        include_str!("admission_test_cases/single_use_growth.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/single_use_growth.pass.rs"),
        include_str!("admission_test_cases/single_use_growth_2.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/single_use_growth.pass.rs"),
        include_str!("admission_test_cases/single_use_growth_3.fail.rs"),
    );
}

/// Neither a raw view nor a catalog label can replace the checked slices.
#[test]
fn retained_image() {
    check(
        include_str!("admission_test_cases/exclusive.pass.rs"),
        include_str!("admission_test_cases/retained_image.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/exclusive.pass.rs"),
        include_str!("admission_test_cases/retained_image_2.fail.rs"),
    );
}

/// A captured instance cannot be redirected or moved to a different store.
#[test]
fn immutable_instance() {
    check(
        include_str!("admission_test_cases/immutable_instance.pass.rs"),
        include_str!("admission_test_cases/immutable_instance.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/immutable_instance.pass.rs"),
        include_str!("admission_test_cases/immutable_instance_2.fail.rs"),
    );
}

/// A raw saved binding cannot stand in for a grant or change its payload.
#[test]
fn import_grants() {
    check(
        include_str!("admission_test_cases/import_grants.pass.rs"),
        include_str!("admission_test_cases/import_grants.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/import_grants.pass.rs"),
        include_str!("admission_test_cases/import_grants_2.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/import_grants.pass.rs"),
        include_str!("admission_test_cases/import_grants_3.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/import_grants.pass.rs"),
        include_str!("admission_test_cases/import_grants_4.fail.rs"),
    );
}

/// Failed links may recycle provisional addresses. Only a published export
/// grant can escape the resolver for reuse in a later link.
#[test]
fn provisional_grants() {
    check(
        include_str!("admission_test_cases/provisional_grants.pass.rs"),
        include_str!("admission_test_cases/provisional_grants.fail.rs"),
    );
}

/// Active reflection requires the requester and distinguishes a stop from
/// incomplete section storage. It cannot certify an instance.
#[test]
fn guarded_metadata() {
    check(
        include_str!("admission_test_cases/guarded_metadata.pass.rs"),
        include_str!("admission_test_cases/guarded_metadata.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/guarded_metadata.pass.rs"),
        include_str!("admission_test_cases/guarded_metadata_2.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/guarded_metadata.pass.rs"),
        include_str!("admission_test_cases/guarded_metadata_3.fail.rs"),
    );
}

/// A raw view cannot be exported as a verified cache image. The checked
/// metadata must cover the exact borrow of all the module's sections.
#[test]
fn cache_export() {
    check(
        include_str!("admission_test_cases/cache_export.pass.rs"),
        include_str!("admission_test_cases/cache_export.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/cache_export.pass.rs"),
        include_str!("admission_test_cases/cache_export_2.fail.rs"),
    );
}

/// Only restore can issue a comparison against a verified integer prefix.
#[test]
fn verified_imports() {
    check(
        include_str!("admission_test_cases/exclusive.pass.rs"),
        include_str!("admission_test_cases/verified_imports.fail.rs"),
    );
}

/// Instance limits cannot be resolved independently on a replacement host.
#[test]
fn no_separate_instance_limits() {
    check(
        include_str!("admission_test_cases/exclusive.pass.rs"),
        include_str!("admission_test_cases/no_separate_instance_limits.fail.rs"),
    );
}

/// A valid linked name sequence cannot be redirected to a different instance.
#[test]
fn linked_export_instance() {
    check(
        include_str!("admission_test_cases/linked_export_instance.pass.rs"),
        include_str!("admission_test_cases/linked_export_instance.fail.rs"),
    );
}

/// Neither replies nor exceptional cleanup may select a recycled depth.
#[test]
fn native_suspension() {
    check(
        include_str!("admission_test_cases/native_suspension.pass.rs"),
        include_str!("admission_test_cases/native_suspension_reply.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/native_suspension.pass.rs"),
        include_str!("admission_test_cases/native_suspension_abandon.fail.rs"),
    );
}

/// While a native key awaits publication, only a different store is usable.
#[test]
fn registry_publication() {
    check(
        include_str!("admission_test_cases/registry_publication.pass.rs"),
        include_str!("admission_test_cases/registry_publication_read.fail.rs"),
    );
    check(
        include_str!("admission_test_cases/registry_publication.pass.rs"),
        include_str!("admission_test_cases/registry_publication_write.fail.rs"),
    );
}

/// A named grant cannot be consumed as optional without handling lookup failure.
#[test]
fn fallible_lookup() {
    check(
        include_str!("admission_test_cases/fallible_lookup.pass.rs"),
        include_str!("admission_test_cases/fallible_lookup.fail.rs"),
    );
}
