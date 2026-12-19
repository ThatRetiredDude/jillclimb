//@ check-fail
//@ diagnostic-span: 5..21
use willclimb::Value;
use willclimb_task::{Error, Host, Operands, Task};
pub fn replace<H: Host>(stack: &mut Operands<H>, task: &Task<'_, H>, value: Value)
    -> Result<(), Error> {
    stack.put(value)
    //~^ ERROR E0061
}
