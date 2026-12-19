//@ check-fail
//@ diagnostic-span: 9..52
use willclimb::{Error, Host, ExceptionId};
use willclimb_stack::{Handler, Stack};
use willclimb_task::Task;
pub fn recover<H: Host>(task: &mut Task<'_, H>, stack: &mut Stack<H>, id: ExceptionId) -> Result<(), Error> {
    if let Some(Handler::Legacy { caught, .. }) = stack.pop_handler(task, id)? {
        let _ = stack.values_mut(); caught.enter()?;
        //~^ ERROR E0499
    }
    Ok(())
}
