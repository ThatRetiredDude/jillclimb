//@ check-pass
use willclimb::{Error, Host};
use willclimb_stack::Caught;
pub fn install<H: Host>(catch: Caught<'_, '_, H>) -> Result<(), Error> {
    catch.enter()
}
