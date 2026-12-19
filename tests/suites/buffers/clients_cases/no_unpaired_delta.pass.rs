//@ check-pass
pub fn refresh(mirror: jillclimb_buffers::Mirror<'_>, bytes: &[u8]) {
    let _ = mirror.write(bytes);
}
