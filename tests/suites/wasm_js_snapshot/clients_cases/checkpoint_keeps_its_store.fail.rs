//@ check-fail
//@ diagnostic-span: 5..43
use jillclimb_extension_wasm::Checkpoint;
pub fn spent(saved: &mut Checkpoint, _other: willclimb::Checkpoint) -> usize {
    saved.store = _other; saved.store.fuel
    //~^ ERROR E0594
}
