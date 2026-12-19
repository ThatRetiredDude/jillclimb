//@ check-pass
use willclimb::{Allocation, Buffer};
pub fn append(b: &mut impl Buffer<u8>) -> Result<(), Allocation> {
    let insert = b.vacant()?;
    insert(1);
    Ok(())
}
