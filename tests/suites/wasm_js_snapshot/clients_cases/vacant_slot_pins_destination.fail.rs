//@ check-fail
//@ diagnostic-span: 5..27
use willclimb::{Allocation, Buffer};
pub fn append(b: &mut impl Buffer<u8>) -> Result<(), Allocation> {
    let insert = b.vacant()?;
    b.push(2)?; insert(1);
    //~^ ERROR E0499
    Ok(())
}
