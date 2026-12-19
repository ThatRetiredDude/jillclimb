//! Type metadata retains its defining module and context.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A provisional key cannot escape when its reservation is abandoned.
#[test]
fn provisional_operand() {
    check(
        include_str!("metadata_clients_cases/provisional_operand.pass.rs"),
        include_str!("metadata_clients_cases/provisional_operand.fail.rs"),
    );
}

/// Metadata words cannot bypass constructor admission.
#[test]
fn private_native_type() {
    check(
        include_str!("metadata_clients_cases/private_native_type.pass.rs"),
        include_str!("metadata_clients_cases/private_native_type.fail.rs"),
    );
}

/// Bridge clients cannot rebase concrete signature references onto another module.
#[test]
fn signature_owner() {
    check(
        include_str!("metadata_clients_cases/signature_owner.pass.rs"),
        include_str!("metadata_clients_cases/signature_owner.fail.rs"),
    );
}

/// A memory index cannot select an exported JavaScript function.
#[test]
fn function_address() {
    check(
        include_str!("metadata_clients_cases/function_address.pass.rs"),
        include_str!("metadata_clients_cases/function_address.fail.rs"),
    );
}

/// The width bit for a table cannot be supplied through a global address.
#[test]
fn metadata_address() {
    check(
        include_str!("metadata_clients_cases/metadata_address.pass.rs"),
        include_str!("metadata_clients_cases/metadata_address.fail.rs"),
    );
}

/// Native global coercions require the store entry that selects the defining module.
#[test]
fn global_owner() {
    check(
        include_str!("metadata_clients_cases/global_owner.pass.rs"),
        include_str!("metadata_clients_cases/global_owner.fail.rs"),
    );
}

/// Only a fresh decode can lend operands, never a cached view.
#[test]
fn no_cached_inputs() {
    check(
        include_str!("metadata_clients_cases/no_cached_inputs.pass.rs"),
        include_str!("metadata_clients_cases/no_cached_inputs.fail.rs"),
    );
}

/// A call still using its arguments excludes another decode into that scratch.
#[test]
fn exclusive_inputs() {
    check(
        include_str!("metadata_clients_cases/exclusive_inputs.pass.rs"),
        include_str!("metadata_clients_cases/exclusive_inputs.fail.rs"),
    );
    check(
        include_str!("metadata_clients_cases/exclusive_inputs.pass.rs"),
        include_str!("metadata_clients_cases/exclusive_inputs_2.fail.rs"),
    );
    check(
        include_str!("metadata_clients_cases/exclusive_inputs.pass.rs"),
        include_str!("metadata_clients_cases/exclusive_inputs_3.fail.rs"),
    );
    check(
        include_str!("metadata_clients_cases/exclusive_inputs.pass.rs"),
        include_str!("metadata_clients_cases/exclusive_inputs_4.fail.rs"),
    );
}

/// Only a verified restore or paid reservation can set scratch capacity.
#[test]
fn no_unpaid_capacity() {
    check(
        include_str!("metadata_clients_cases/no_unpaid_capacity.pass.rs"),
        include_str!("metadata_clients_cases/no_unpaid_capacity.fail.rs"),
    );
}

/// Moving both Wasm owners cannot leave another capture's JS binding behind.
#[test]
fn restored_owners() {
    check(
        include_str!("metadata_clients_cases/restored_owners.pass.rs"),
        include_str!("metadata_clients_cases/restored_owners.fail.rs"),
    );
}

/// Acquiring the callee borrows the request and issues a single-use promotion.
#[test]
fn promote_callee_once() {
    check(
        include_str!("metadata_clients_cases/promote_callee_once.pass.rs"),
        include_str!("metadata_clients_cases/promote_callee_once.fail.rs"),
    );
    check(
        include_str!("metadata_clients_cases/promote_callee_once.pass.rs"),
        include_str!("metadata_clients_cases/promote_callee_once_2.fail.rs"),
    );
}

/// A detached grant cannot replace the service recorded with this catalog.
#[test]
fn catalog_service() {
    check(
        include_str!("metadata_clients_cases/catalog_service.pass.rs"),
        include_str!("metadata_clients_cases/catalog_service.fail.rs"),
    );
}

/// Operand clients cannot pick an arity or resume a callback at a reused depth.
#[test]
fn operand_arity() {
    check(
        include_str!("metadata_clients_cases/operand_arity.pass.rs"),
        include_str!("metadata_clients_cases/operand_arity.fail.rs"),
    );
    check(
        include_str!("metadata_clients_cases/operand_arity.pass.rs"),
        include_str!("metadata_clients_cases/operand_arity_2.fail.rs"),
    );
}

/// A pending call keeps the checked operand words immutable through conversion.
#[test]
fn borrowed_words() {
    check(
        include_str!("metadata_clients_cases/borrowed_words.pass.rs"),
        include_str!("metadata_clients_cases/borrowed_words.fail.rs"),
    );
}

/// Native reflection needs the original module, even for an export descriptor.
#[test]
fn native_reflection_source() {
    check(
        include_str!("metadata_clients_cases/native_reflection_source.pass.rs"),
        include_str!("metadata_clients_cases/native_reflection_source.fail.rs"),
    );
}

/// No access to stale rows or mutable storage after a native batch completes.
#[test]
fn fresh_native_inputs() {
    check(
        include_str!("metadata_clients_cases/fresh_native_inputs.pass.rs"),
        include_str!("metadata_clients_cases/fresh_native_inputs.fail.rs"),
    );
    check(
        include_str!("metadata_clients_cases/fresh_native_inputs.pass.rs"),
        include_str!("metadata_clients_cases/fresh_native_inputs_2.fail.rs"),
    );
}

/// An installer cannot authenticate a method or devote the same catalog to a second service.
#[test]
fn install_once() {
    check(
        include_str!("metadata_clients_cases/install_once.pass.rs"),
        include_str!("metadata_clients_cases/install_without_grant.fail.rs"),
    );
    check(
        include_str!("metadata_clients_cases/install_once.pass.rs"),
        include_str!("metadata_clients_cases/install_exclusive.fail.rs"),
    );
    check(
        include_str!("metadata_clients_cases/install_once.pass.rs"),
        include_str!("metadata_clients_cases/install_once.fail.rs"),
    );
    check(
        include_str!("metadata_clients_cases/install_once.pass.rs"),
        include_str!("metadata_clients_cases/install_once_2.fail.rs"),
    );
}

/// A numeric host projection cannot supply the type of a native coercion.
#[test]
fn native_type() {
    check(
        include_str!("metadata_clients_cases/native_type.pass.rs"),
        include_str!("metadata_clients_cases/native_type.fail.rs"),
    );
}

/// Native callers cannot resolve a parameter in a peer's type index space.
#[test]
fn native_owner() {
    check(
        include_str!("metadata_clients_cases/native_owner.pass.rs"),
        include_str!("metadata_clients_cases/native_owner.fail.rs"),
    );
}

/// A saved descriptor byte cannot go straight into a standalone table.
#[test]
fn table_element() {
    check(
        include_str!("metadata_clients_cases/table_element.pass.rs"),
        include_str!("metadata_clients_cases/table_element.fail.rs"),
    );
}

/// A link's provisional reference index cannot escape through the value encoder.
#[test]
fn private_import_stage() {
    check(
        include_str!("metadata_clients_cases/private_import_stage.pass.rs"),
        include_str!("metadata_clients_cases/private_import_stage.fail.rs"),
    );
    check(
        include_str!("metadata_clients_cases/private_import_stage.pass.rs"),
        include_str!("metadata_clients_cases/private_import_type.fail.rs"),
    );
}
