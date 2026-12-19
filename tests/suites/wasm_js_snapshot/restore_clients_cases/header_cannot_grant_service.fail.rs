//@ check-fail
//@ diagnostic-span: 35..72
use jillclimb_extension_wasm::Checkpoint;
pub fn read(saved: &Checkpoint) { let _ = saved.trusted_rebind((), ()); }
//~^ ERROR E0599
