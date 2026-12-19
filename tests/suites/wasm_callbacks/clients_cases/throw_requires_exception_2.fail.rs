//@ check-fail
//@ diagnostic-span: 12..26
use willclimb::{Error, ExceptionId, HostException, TagId};
pub fn throw(_tag: TagId, _id: ExceptionId, ex: HostException) -> Error {
    Error::Exception(_id)
    //~^ ERROR E0308
}
