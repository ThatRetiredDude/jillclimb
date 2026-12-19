//@ check-pass
use jillclimb_builtin_work::{Preparation, Reply, Resume};
pub fn answer<'a>(guest: Resume<'a>, request: Preparation<Resume<'a>>)
    -> [Reply<Resume<'a>>; 2] {
    [Reply::Guest(guest, Ok(jillclimb_value::Value::Undefined)), Reply::Prepared(request)]
}
