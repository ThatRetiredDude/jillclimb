//@ check-fail
//@ diagnostic-span: 5..50
use willclimb_task::{Error, Host, Operands, Task};
pub fn view<H: Host>(stack: &mut Operands<H>, task: &Task<'_, H>) -> Result<usize, Error> {
    let rows = stack.read_from(task, 0)?;
    let len = rows.len();
    stack.truncate(task, 0)?; let _ = rows.len();
    //~^ ERROR E0502
    Ok(len)
}
