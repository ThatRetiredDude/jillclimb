//@ check-fail
//@ diagnostic-span: 5..57
use jillclimb_image_storage::Published;
pub fn adopt<'a>(old: &'a Published<Vec<u8>, usize>, bytes: &'a [u8])
    -> Option<Published<&'a [u8], usize>>
{
    let _ = bytes;
    Some(Published { buffer: bytes, ..old.borrowed()? })
    //~^ ERROR E0451
}
