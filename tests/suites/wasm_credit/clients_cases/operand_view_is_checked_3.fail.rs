//@ check-fail
//@ diagnostic-span: 16..44
use willclimb_task::{Error, Host, Operands, Task};
pub fn view<H: Host>(stack: &mut Operands<H>, task: &Task<'_, H>) -> Result<usize, Error> {
    let rows = stack.read_range(task, 0..1)?;
    //~^ ERROR E0624
    let len = rows.len();
    stack.truncate(task, 0)?;
    Ok(len)
}
