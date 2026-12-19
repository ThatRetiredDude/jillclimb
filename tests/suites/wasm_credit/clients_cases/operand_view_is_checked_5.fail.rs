//@ check-fail
//@ diagnostic-span: 5..22
use willclimb_task::{Error, Host, Operands, Task};
pub fn view<H: Host>(stack: &mut Operands<H>, task: &Task<'_, H>) -> Result<usize, Error> {
    let rows = stack.read_from(task, 0)?;
    let len = rows.len();
    stack.truncate(0)?;
    //~^ ERROR E0061
    Ok(len)
}
