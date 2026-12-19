//@ check-fail
//@ diagnostic-span: 39..53
use jillclimb_jobs::Reactions;
use jillclimb_value::ObjectId;
pub fn suspend(ok: ObjectId, error: ObjectId) -> Reactions {
    Reactions::Await { fulfilled: ok, rejected: None }
    //~^ ERROR E0308
}
