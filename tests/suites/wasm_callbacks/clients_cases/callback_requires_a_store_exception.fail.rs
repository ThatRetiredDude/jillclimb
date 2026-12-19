//@ check-fail
//@ diagnostic-span: 20..38
use willclimb::{CallbackError, HostException};
pub fn throw(ex: HostException) -> CallbackError {
    CallbackError::Exception(ex.id())
    //~^ ERROR E0308
}
