//@ check-fail
//@ diagnostic-span: 24..39
use jillclimb_jobs::Reactions;
use jillclimb_value::ObjectId;
pub fn suspend(ok: ObjectId, error: ObjectId) -> Reactions {
    Reactions::Await { fulfilled: None, rejected: error }
    //~^ ERROR E0308
}
