//@ check-fail
//@ diagnostic-span: 9..51
use willclimb_task::{EmptyBuffers, Error, Host, List, Task};
pub fn create<H: Host>(task: Task<'_, H>) -> Result<List<H, u8>, Error> {
    EmptyBuffers::open(task, |payer, source| {
        *source = EmptyBuffers::new(payer.host());
        //~^ ERROR E0594
        source.make(List::new)
    })
}
