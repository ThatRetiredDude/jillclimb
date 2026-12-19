//@ check-pass
use jillclimb_realm_lease::Lock;
pub fn withdraw<T>(lock: &impl Lock<Option<T>>) {
    let mut kept = None::<T>;
    lock.with(|slot| kept = slot.take());
    drop(kept);
}
