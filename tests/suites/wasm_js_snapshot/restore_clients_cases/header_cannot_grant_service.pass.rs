//@ check-pass
use jillclimb_extension_wasm::Checkpoint;
pub fn read(saved: &Checkpoint) { let _ = &saved.binding; }
