//! A borrowed slot grants only the operations of the lease that holds it.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

const READ: &str = r"
use jillclimb_realm_lease::{Lock, ReadLease};
pub fn read<L: Lock<jillclimb_realm_lease::Slot<u32>>>(slot: &L) -> Option<u32> {
    let lease = ReadLease::new(slot)?;
    let value = lease.state()?;
    Some(*value)
}
";

const WRITE: &str = r"
use jillclimb_realm_lease::{Lock, Retirement, WriteLease};
pub fn abandon<L: Lock<jillclimb_realm_lease::Slot<u32>>>(slot: &L, agent: &impl Retirement<u32>, _other: &impl Retirement<i32>) -> Option<()> {
    let mut lease = WriteLease::new(slot, agent)?;
    let (value, changes) = lease.edit()?;
    changes.mark();
    *value = 7;
    Some(())
}
";

const MOVABLE: &str = r"
use jillclimb_realm_lease::{Lock, ReadLease, WriteLease};
pub fn transfer<T: Send, L: Lock<jillclimb_realm_lease::Slot<T>> + Sync>(slot: &L, agent: &impl jillclimb_realm_lease::Retirement<T>) {
    fn movable(_: impl Send) {}
    movable(ReadLease::new(slot));
    movable(WriteLease::new(slot, agent));
    let _ = <L as Lock<jillclimb_realm_lease::Slot<T>>>::occupied;
}
";

/// Holding the read lease prevents upgrading or mutating a borrowed
/// value. The value cannot survive release of the slot.
#[test]
fn read_permissions() {
    check(READ, "lease.state()", "lease.edit()", "E0599");
    check(READ, "Some(*value)", "*value = 7; Some(*value)", "E0594");
    check(READ, "Some(*value)", "drop(lease); Some(*value)", "E0505");
}

/// Clearing the pending flag directly would bypass the publication check.
#[test]
fn pending_flag_is_private() {
    check(
        WRITE,
        "changes.mark();",
        "changes.pending = false;",
        "E0616",
    );
}

/// Both lease kinds can move even if the state is only Send.
/// An unsynchronized Cell cannot supply a realm lock.
#[test]
fn synchronized_slot() {
    check(
        MOVABLE,
        "<L as Lock<jillclimb_realm_lease::Slot<T>>>",
        "<core::cell::Cell<Option<Option<T>>> as Lock<jillclimb_realm_lease::Slot<T>>>",
        "E0277",
    );
}

/// Every mutable transfer needs a cleanup hook for the exact state type.
#[test]
fn retirement_is_required_and_typed() {
    check(
        WRITE,
        "WriteLease::new(slot, agent)",
        "WriteLease::new(slot)",
        "E0061",
    );
    check(WRITE, "new(slot, agent)", "new(slot, _other)", "E0277");
}
