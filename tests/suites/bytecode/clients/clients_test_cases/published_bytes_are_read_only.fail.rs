//@ check-fail
//@ diagnostic-span: 5..21
use jillclimb_image_storage::Published;
pub fn view(storage: &mut Published<Vec<u8>, usize>) -> usize {
    storage.as_mut().map_or(0, <[u8]>::len)
    //~^ ERROR E0599
}
