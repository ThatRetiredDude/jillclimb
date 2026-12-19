//@ check-fail
//@ diagnostic-span: 22..33
use jillclimb_realm_lease::Lock;
pub fn withdraw<T>(lock: &impl Lock<Option<T>>) {
    let mut kept = None::<T>;
    lock.with(|slot| slot.take());
    //~^ ERROR E0308
    drop(kept);
}
