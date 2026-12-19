//@ check-pass
use willclimb::{Error, Host};
use willclimb_stack::{Caught, Stack};
pub fn recover<H: Host>(caught: Caught<'_, '_, H>, _other: &mut Stack<H>) -> Result<(), Error> {
    caught.enter()
}
