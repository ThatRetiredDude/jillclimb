//@ check-fail
//@ diagnostic-span: 13..30
use climb_buffer_bytes::Writeback;
pub fn publish(p: Writeback<'_, ()>, target: &mut [u8]) {
    let _ = p.confirm(target);
    //~^ ERROR E0599
}
