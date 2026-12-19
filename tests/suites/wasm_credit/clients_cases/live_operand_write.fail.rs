//@ check-fail
//@ diagnostic-span: 5..24
use willclimb::Value;
use willclimb_task::{Error, Host, Operands, Task};
pub fn replace<H: Host>(stack: &mut Operands<H>, task: &Task<'_, H>, value: Value)
    -> Result<(), Error> {
    stack.set(0, value)
    //~^ ERROR E0061
}
