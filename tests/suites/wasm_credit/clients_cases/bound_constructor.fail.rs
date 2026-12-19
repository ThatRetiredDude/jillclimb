//@ check-fail
//@ diagnostic-span: 9..31
use willclimb_task::{EmptyBuffers, Error, Host, List, Task};
pub fn create<H: Host>(task: Task<'_, H>) -> Result<List<H, u8>, Error> {
    EmptyBuffers::open(task, |payer, source| {
        source.stopped = None;
        //~^ ERROR E0616
        source.make(List::new)
    })
}
