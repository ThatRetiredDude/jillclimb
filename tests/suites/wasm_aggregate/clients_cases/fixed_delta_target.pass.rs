//@ check-pass
use climb_buffer_bytes::{Capacity, Mirror};
pub fn sync(bank: Mirror<'_>) -> Result<(), Capacity> {
    bank.write(&[])
}
