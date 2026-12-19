//@ check-fail
//@ diagnostic-span: 8..10
use willclimb::{Results, DirectReply, HostError};
pub fn answer(r: Results<'_>) -> Result<DirectReply<'_>, HostError> {
    Ok(())
    //~^ ERROR E0308
}
