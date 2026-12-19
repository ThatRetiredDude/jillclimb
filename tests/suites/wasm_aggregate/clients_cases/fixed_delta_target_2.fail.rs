//@ check-fail
//@ diagnostic-span: 10..29
use climb_buffer_bytes::{Capacity, HostMirror, Mirror, Pairing};
pub fn sync(pair: &mut Pairing, fixed: &mut HostMirror<'_>,
            _bank: Mirror<'_>) -> Result<(), Capacity> {
    pair.refresh_host(_bank, &[], 0..0)
    //~^ ERROR E0308
}
