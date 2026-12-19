//@ check-fail
//@ diagnostic-span: 20..33
use jillclimb_buffers::Mirror;
pub fn transfer(mirror: Mirror<'_>, _external: &mut [u8]) {
    let _ = mirror.acknowledge();
    //~^ ERROR E0624
}
