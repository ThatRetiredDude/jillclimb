//@ check-fail
//@ diagnostic-span: 13..38
pub fn refresh(mirror: jillclimb_buffers::Mirror<'_>, bytes: &[u8]) {
    let _ = mirror.write(bytes, 0..0);
    //~^ ERROR E0061
}
