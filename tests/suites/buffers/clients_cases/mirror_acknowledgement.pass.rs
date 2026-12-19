//@ check-pass
use jillclimb_buffers::Mirror;
pub fn transfer(mirror: Mirror<'_>, _external: &mut [u8]) {
    let _ = mirror.read(_external);
}
