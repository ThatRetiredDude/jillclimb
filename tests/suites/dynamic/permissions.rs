//! Guest compilation grants are independent of source storage and realm grants.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Guest compilation requires its own provider even when a host supplies
/// temporary source storage. The permission check needs no storage service.
#[test]
fn storage_has_no_grant() {
    check(
        "use jillclimb_compile_permission::{StringCompilationHost, authorize};
        use jillclimb_guest_source::DynamicHost;
        use jillclimb_policy::{Budget, Cancellation};
        pub fn permission<P: Cancellation + StringCompilationHost, H: Cancellation + DynamicHost>(
            grant: &P, _storage: &H, budget: &mut Budget,
        ) {
            let _ = authorize(grant, budget);
        }",
        "authorize(grant, budget)",
        "authorize(_storage, budget)",
        "E0277",
    );
}

/// A selector supplies exactly the named capability. An existing realm
/// provider with a similar boolean predicate cannot authorize eval.
#[test]
fn permissions_are_distinct() {
    check(
        "use jillclimb_compile_permission::{
            NoStringCompilation, StringCompilationHost, StringCompilationPermission
        };
        use jillclimb_realm_permission::NoSecondaryRealms;
        pub struct Access<P>(P);
        impl<P: StringCompilationPermission> StringCompilationHost for Access<P> {
            type Compilation = P;
            fn string_compilation(&self) -> &P { &self.0 }
        }
        pub fn check(storage: &impl StringCompilationHost) {
            let _ = storage.string_compilation();
        }
        pub fn select(grant: NoStringCompilation, _other: NoSecondaryRealms) {
            check(&Access(grant));
        }",
        "check(&Access(grant))",
        "check(&Access(_other))",
        "E0277",
    );
}

/// Source and image requests both produce bytes. Neither provider trait
/// can stand in for the other, and each request future must be Send.
#[test]
fn buffers_have_distinct_purposes() {
    let client = r#"
        use jillclimb_guest_source::DynamicHost;
        use jillclimb_image_storage::ImageHost;
        fn movable(_: impl Future + Send) {}
        fn source(host: &impl DynamicHost) { movable(host.source_buffer(1)); }
        fn image(host: &impl ImageHost) { movable(host.bytecode_buffer(1)); }
        pub fn request(bytes: &impl DynamicHost, code: &impl ImageHost) {
            source(bytes);
            image(code);
        }
    "#;
    check(client, "source(bytes)", "source(code)", "E0277");
    check(client, "image(code)", "image(bytes)", "E0277");
}
