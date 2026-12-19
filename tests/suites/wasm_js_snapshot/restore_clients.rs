//! Ownership and admission at the paired restore boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

const CLIENT: &str = "
use jillclimb_extension_wasm::{Bridge, Checkpoint, Modules, RestoreCatalog, RestoreModules};
use willclimb::{Limits, Policy, SnapshotError, SnapshotReader};
pub async fn load<H: Modules + RestoreModules>(
    host: &H, saved: &Checkpoint, reader: &mut impl SnapshotReader,
) -> Result<(), SnapshotError> {
    let mut catalog = RestoreCatalog::new(host);
    let bridge = Bridge::restore(&mut catalog, Policy::default(), Limits::default(), saved, reader).await?;
    drop(bridge); drop(catalog);
    Ok(())
}";

/// A live bridge keeps its catalog alive and exclusively borrowed.
#[test]
fn code_outlives_loaded_bridge() {
    check(
        CLIENT,
        "drop(bridge); drop(catalog);",
        "drop(catalog); drop(bridge);",
        "E0505",
    );
}

/// Implementing append-only retention cannot authorize restore.
#[test]
fn restore_requires_module_admission() {
    check(
        "use jillclimb_extension_wasm::Modules;
         pub fn retain<H: Modules>(host: &H, image: willclimb::Module<H>) {
             let _ = host.retain(image);
         }",
        "host.retain(image)",
        "host.reserve_modules(1)",
        "E0599",
    );
}

/// The decoder's reservation capability does not authorize permanent retention.
#[test]
fn admission_cannot_publish_a_module() {
    check(
        "use jillclimb_extension_wasm::RestoreModules;
         pub fn decode<H: RestoreModules>(host: &H, _image: willclimb::Module<H>) {
             let _ = host.reserve_modules(1);
         }",
        "host.reserve_modules(1)",
        "host.retain(_image)",
        "E0599",
    );
}

/// Decoding code and guest state does not produce an executable service.
#[test]
fn restore_requires_a_fresh_grant() {
    check(
        CLIENT,
        "drop(bridge); drop(catalog);",
        "let _: Bridge<'_, H> = bridge;",
        "E0308",
    );
}

/// A header alone never authorizes a rebind, even if it names a valid handle.
#[test]
fn header_cannot_grant_service() {
    check(
        "use jillclimb_extension_wasm::Checkpoint;
         pub fn read(saved: &Checkpoint) { let _ = &saved.binding; }",
        "let _ = &saved.binding;",
        "let _ = saved.trusted_rebind((), ());",
        "E0599",
    );
}
