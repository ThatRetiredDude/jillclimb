//! Permission for guest-initiated compilation of JavaScript strings.
#![no_std]

use core::convert::Infallible;

use jillclimb_policy::{Budget, Cancellation, Capability, Fault};

/// Explicit authority for eval, function constructors and script requests
/// from extensions. Budgets, bytecode and snapshots cannot grant it.
pub trait StringCompilationPermission: Sync {
    fn granted(&self) -> bool;
}

/// Select the current permission on each check. The provider is independent
/// of both the compiler and the temporary source storage.
pub trait StringCompilationHost: Sync {
    type Compilation: StringCompilationPermission;

    fn string_compilation(&self) -> &Self::Compilation;

    /// Optional admission bound on the peak grammar depth of a valid
    /// dynamic program. Exceeding it raises a guest range error before
    /// lowering. The host's work and storage budgets govern parsing.
    fn compilation_depth_limit(&self) -> Option<usize> {
        None
    }
}

/// Deny guest string compilation, including in a permissive realm.
pub struct NoStringCompilation;

impl StringCompilationPermission for NoStringCompilation {
    fn granted(&self) -> bool {
        false
    }
}

/// Check the running instance's permission without invoking the compiler.
pub fn authorize<H>(host: &H, budget: &mut Budget) -> Result<(), Fault<Infallible>>
where
    H: Cancellation + StringCompilationHost,
{
    budget.check_grant(host, Capability::StringCompilation, || {
        host.string_compilation().granted()
    })
}
