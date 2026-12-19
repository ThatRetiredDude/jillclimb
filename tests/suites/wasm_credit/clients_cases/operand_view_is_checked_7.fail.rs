//@ check-fail
//@ diagnostic-span: 16..46
use willclimb_task::{Error, Host, Operands, Task};
pub fn view<H: Host>(stack: &mut Operands<H>, task: &Task<'_, H>) -> Result<usize, Error> {
    let rows = stack.read_from(task, 0).len();
    //~^ ERROR E0599
    let len = rows.len();
    stack.truncate(task, 0)?;
    Ok(len)
}
