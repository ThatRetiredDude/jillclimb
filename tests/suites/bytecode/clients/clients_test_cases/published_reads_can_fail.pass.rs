//@ check-pass
use jillclimb_image_storage::Published;
pub fn view(storage: &Published<Vec<u8>, usize>) -> Option<&[u8]> {
    storage.read()
}
