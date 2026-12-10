//! Permission to create or restore secondary realms within one instance.
#![no_std]

use core::convert::Infallible;

use jillclimb_policy::{Budget, Cancellation, Capability, Fault};

/// Additional realms share the instance's services, budget, heap and jobs.
/// Revocation prevents new realms and restores. Existing aliases survive.
/// Use separate interpreter instances for isolation.
pub trait SecondaryRealmPermission: Sync {
    fn granted(&self) -> bool;
}

/// Select the live provider each time a grant is required, including after
/// storage callbacks and after checking the end of a snapshot.
pub trait SecondaryRealmHost: Sync {
    type Realms: SecondaryRealmPermission;

    fn secondary_realms(&self) -> &Self::Realms;
}

/// Use when this instance must only contain its primary global.
pub struct NoSecondaryRealms;

impl SecondaryRealmPermission for NoSecondaryRealms {
    fn granted(&self) -> bool {
        false
    }
}

/// Honor any prior stop before consulting the grant. On success, check
/// cancellation again before the caller can publish a new global.
pub fn authorize<H>(host: &H, budget: &mut Budget) -> Result<(), Fault<Infallible>>
where
    H: Cancellation + SecondaryRealmHost,
{
    budget.check_grant(host, Capability::SecondaryRealms, || {
        host.secondary_realms().granted()
    })
}
