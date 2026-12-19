//@ check-pass
use climb_buffer_bytes::Writeback;
pub fn publish(p: Writeback<'_, ()>, target: &mut [u8]) {
    let _ = p.copy_to(target);
}
