//@ check-pass
use willclimb_task::{EmptyBuffers, Error, Host, List, Task};
pub fn create<H: Host>(task: Task<'_, H>) -> Result<List<H, u8>, Error> {
    EmptyBuffers::open(task, |payer, source| {
        let _ = payer.host();
        source.make(List::new)
    })
}
