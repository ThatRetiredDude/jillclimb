//! Permission to request imports is distinct from unrelated host services.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Permission and provider selection need no storage, cancellation or clock.
#[test]
fn standalone_provider() {
    check(
        "use core::convert::Infallible;
        use jillclimb_import_permission::{ImportHost, ImportPermission, require};
        use jillclimb_policy::{Fault, Host};
        pub struct Grant(bool);
        impl ImportPermission for Grant {
            fn granted(&self) -> bool { self.0 }
        }
        pub struct Access(Grant);
        impl ImportHost for Access {
            type Imports = Grant;
            fn imports(&self) -> &Grant { &self.0 }
        }
        pub fn check(host: &Access) -> Result<(), Fault<Infallible>> {
            require(host.imports())
        }
        pub fn unrelated<T: Host>(_host: &T) {}",
        "require(host.imports())",
        "unrelated(host.imports()); require(host.imports())",
        "E0277",
    );
}

/// A general host bound cannot select or consult a dynamic import permission.
#[test]
fn host_has_no_import_authority() {
    check(
        "use jillclimb_import_permission::{ImportHost, ImportPermission};
        use jillclimb_policy::Host;
        pub fn check<T: Host, P: ImportHost>(_host: &T, provider: &P) -> bool {
            provider.imports().granted()
        }",
        "provider.imports()",
        "_host.imports()",
        "E0599",
    );
}
