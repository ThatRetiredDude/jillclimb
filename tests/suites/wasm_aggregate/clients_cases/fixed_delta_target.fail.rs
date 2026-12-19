//@ check-fail
//@ diagnostic-span: 5..28
use climb_buffer_bytes::{Capacity, Mirror};
pub fn sync(bank: Mirror<'_>) -> Result<(), Capacity> {
    bank.refresh(&[], 0..0)
    //~^ ERROR E0624
}
