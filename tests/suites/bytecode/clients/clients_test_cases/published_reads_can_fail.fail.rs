//@ check-fail
//@ diagnostic-span: 5..27
use jillclimb_image_storage::Published;
pub fn view(storage: &Published<Vec<u8>, usize>) -> Option<&[u8]> {
    Some(storage.as_ref())
    //~^ ERROR E0599
}
