//@ check-pass
use jillclimb_extension_wasm::Checkpoint;
pub fn spent(saved: &mut Checkpoint, _other: willclimb::Checkpoint) -> usize {
    saved.store.fuel
}
