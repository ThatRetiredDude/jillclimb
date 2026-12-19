//@ check-fail
//@ diagnostic-span: 20..52
use jillclimb_buffers::Mirror;
pub fn transfer(mirror: Mirror<'_>, _external: &mut [u8]) {
    let _ = mirror.read(|_: &[u8]| Ok::<_, ()>(()));
    //~^ ERROR E0308
}
