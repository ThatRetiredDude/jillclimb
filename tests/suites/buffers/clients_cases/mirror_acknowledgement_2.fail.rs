//@ check-fail
//@ diagnostic-span: 20..37
use jillclimb_buffers::Mirror;
pub fn transfer(mirror: Mirror<'_>, _external: &mut [u8]) {
    let _ = mirror.stage::<()>(None);
    //~^ ERROR E0599
}
