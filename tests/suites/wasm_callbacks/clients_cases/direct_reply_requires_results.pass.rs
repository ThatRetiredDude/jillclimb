//@ check-pass
use willclimb::{Results, DirectReply, HostError};
pub fn answer(r: Results<'_>) -> Result<DirectReply<'_>, HostError> {
    Ok(r.write([]))
}
