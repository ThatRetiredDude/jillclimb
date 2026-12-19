//@ check-fail
//@ diagnostic-span: 12..27
use willclimb::{Error, ExceptionId, HostException, TagId};
pub fn throw(_tag: TagId, _id: ExceptionId, ex: HostException) -> Error {
    Error::Exception(_tag)
    //~^ ERROR E0308
}
