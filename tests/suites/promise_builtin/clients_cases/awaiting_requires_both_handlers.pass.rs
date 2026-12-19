//@ check-pass
use jillclimb_jobs::Reactions;
use jillclimb_value::ObjectId;
pub fn suspend(ok: ObjectId, error: ObjectId) -> Reactions {
    Reactions::Await { fulfilled: ok, rejected: error }
}
