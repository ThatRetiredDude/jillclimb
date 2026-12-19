//@ check-fail
//@ diagnostic-span: 5..34
use willclimb::{Error, Host};
use willclimb_stack::Caught;
pub fn install<H: Host>(catch: Caught<'_, '_, H>) -> Result<(), Error> {
    catch.enter()?; catch.enter()
    //~^ ERROR E0382
}
