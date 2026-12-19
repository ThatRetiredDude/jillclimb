//@ check-pass
use climb_buffer_bytes::{Capacity, HostMirror, Mirror, Pairing};
pub fn sync(pair: &mut Pairing, fixed: &mut HostMirror<'_>,
            _bank: Mirror<'_>) -> Result<(), Capacity> {
    pair.refresh_host(fixed, &[], 0..0)
}
