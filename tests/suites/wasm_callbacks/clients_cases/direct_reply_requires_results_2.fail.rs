//@ check-fail
//@ diagnostic-span: 5..33
use willclimb::{Results, DirectReply, HostError};
pub fn answer(r: Results<'_>) -> Result<DirectReply<'_>, HostError> {
    r.write([]); Ok(r.write([]))
    //~^ ERROR E0382
}
