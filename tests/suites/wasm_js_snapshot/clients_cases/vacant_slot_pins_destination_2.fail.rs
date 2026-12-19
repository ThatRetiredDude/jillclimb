//@ check-fail
//@ diagnostic-span: 5..26
use willclimb::{Allocation, Buffer};
pub fn append(b: &mut impl Buffer<u8>) -> Result<(), Allocation> {
    let insert = b.vacant()?;
    insert(1); insert(2);
    //~^ ERROR E0382
    Ok(())
}
