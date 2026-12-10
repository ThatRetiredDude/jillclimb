//! Grants for new globals are independent of environment storage.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Lexical work and primary-only restore need no authority over other
/// globals. A storage bound alone cannot select a realm permission.
#[test]
fn storage_has_no_grant() {
    check(
        "use jillclimb_environment::{EnvironmentAccess, EnvironmentHost, EnvironmentId, Environments};
        use jillclimb_policy::{Budget, Host};
        use jillclimb_realm_permission::SecondaryRealmHost;
        use jillclimb_snapshot::{Decoder, Reader};
        pub async fn restore<H: Host + EnvironmentAccess<EnvironmentError = H::Error>, R: Reader>(
            host: &H, budget: &mut Budget, input: &mut Decoder<'_, H, R>
        ) {
            if let Ok(mut env) = Environments::<H>::read_snapshot(host, budget, input, |_| false, |_| false).await {
                let _ = env.nest_checked(host, budget, EnvironmentId::GLOBAL);
            }
        }
        pub fn realms<H: EnvironmentHost, P: SecondaryRealmHost>(_host: &H, provider: &P) {
            let _ = provider.secondary_realms();
        }",
        "provider.secondary_realms()",
        "_host.secondary_realms()",
        "E0599",
    );
}

/// Cancellation and ordinary Host services cannot stand in for a realm grant.
#[test]
fn requires_explicit_permission() {
    check(
        "use jillclimb_policy::{Budget, Cancellation, Host};
        use jillclimb_realm_permission::{SecondaryRealmHost, authorize};
        pub fn check<T: Host, P: Cancellation + SecondaryRealmHost>(_host: &T, live: &P, budget: &mut Budget) {
            let _ = authorize(live, budget);
        }",
        "authorize(live, budget)",
        "authorize(_host, budget)",
        "E0277",
    );
}
