//@ check-pass
use jillclimb_binary::BigIntSlot;
pub fn put(slot: BigIntSlot<'_>, n: u64) { slot.set(n); }
