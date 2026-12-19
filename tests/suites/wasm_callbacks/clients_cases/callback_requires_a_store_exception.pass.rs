//@ check-pass
use willclimb::{CallbackError, HostException};
pub fn throw(ex: HostException) -> CallbackError {
    CallbackError::Exception(ex)
}
