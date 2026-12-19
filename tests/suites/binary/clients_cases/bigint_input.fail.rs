//@ check-fail
//@ diagnostic-span: 44..61
use jillclimb_binary::BigIntSlot;
pub fn put(slot: BigIntSlot<'_>, n: u64) { slot.set(1.0_f64); }
//~^ ERROR E0308
