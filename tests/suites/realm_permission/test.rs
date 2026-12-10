//! Revocation and stop ordering without an interpreter or storage provider.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

use jillclimb_policy::{Budget, Cancellation, Capability, Fault, Policy};
use jillclimb_realm_permission::{SecondaryRealmHost, SecondaryRealmPermission, authorize};

struct Signals {
    selections: AtomicU32,
    grant: Grant,
}

impl SecondaryRealmHost for Signals {
    type Realms = Grant;

    fn secondary_realms(&self) -> &Grant {
        self.selections.fetch_add(1, SeqCst);
        &self.grant
    }
}

impl Cancellation for Signals {
    fn is_cancelled(&self) -> bool {
        self.grant.cancelled.load(SeqCst)
    }
}

struct Grant {
    allowed: bool,
    cancelled: AtomicBool,
}

impl SecondaryRealmPermission for Grant {
    fn granted(&self) -> bool {
        self.cancelled.store(true, SeqCst);
        self.allowed
    }
}

/// Denial from the grant itself wins. A granting callback cannot override
/// cancellation. A prior stop blocks even provider selection.
#[test]
fn authorization_order() {
    for policy in [Policy::default(), Policy::permissive()] {
        for allowed in [false, true] {
            let host = Signals {
                selections: AtomicU32::new(0),
                grant: Grant {
                    allowed,
                    cancelled: AtomicBool::new(false),
                },
            };
            let mut budget = Budget::new(&policy);
            let expected = if allowed {
                Fault::Cancelled
            } else {
                Fault::MissingCapability(Capability::SecondaryRealms)
            };
            assert_eq!(authorize(&host, &mut budget), Err(expected));
            assert_eq!(authorize(&host, &mut budget), Err(Fault::Cancelled));
            host.grant.cancelled.store(false, SeqCst);
            assert_eq!(authorize(&host, &mut budget), Err(Fault::Cancelled));
            assert_eq!(host.selections.load(SeqCst), 1);
        }
    }
}
