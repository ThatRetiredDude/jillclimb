//! A borrowed slot grants only the operations of the lease that holds it.
#![forbid(unsafe_code)]
#![cfg(test)]

use compile_fail::check;

const READ: &str = r"
use realm_lease::{Lock, ReadLease};
pub fn read<L: Lock<Option<u32>>>(slot: &L) -> Option<u32> {
    let lease = ReadLease::new(slot)?;
    let value = lease.state()?;
    Some(*value)
}
";

const WRITE: &str = r"
use realm_lease::{Lock, WriteLease};
pub fn abandon<L: Lock<Option<u32>>>(slot: &L) -> Option<()> {
    let mut lease = WriteLease::new(slot)?;
    let (value, changes) = lease.edit()?;
    changes.mark();
    *value = 7;
    Some(())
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
