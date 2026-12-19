//@ check-pass
use jillclimb_image_storage::Published;
pub fn view(storage: &mut Published<Vec<u8>, usize>) -> usize {
    storage.read().map_or(0, <[u8]>::len)
}
