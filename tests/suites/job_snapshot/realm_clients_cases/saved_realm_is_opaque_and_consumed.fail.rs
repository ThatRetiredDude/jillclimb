//@ check-fail
//@ diagnostic-span: 53..81
use jillclimb_jobs::{JobHost, Promise, Reactions, RealmTarget, Restore, SavedRealm};
use jillclimb_policy::Fault;
use jillclimb_value::{ObjectId, RealmId};

pub fn restore<H: JobHost>(queue: &mut Restore<'_, H>, source: &mut Promise,
                           reactions: Reactions, saved: SavedRealm, other: SavedRealm,
                           receiver: ObjectId, function: ObjectId,
                           lookup: fn(RealmTarget) -> Result<Option<RealmId>, Fault<H::Error>>) {
    let _ = queue.reaction::<()>(source, reactions, saved, |_| Ok(Some(other.0)));
    //~^ ERROR E0616
    let _ = queue.thenable::<()>(source, receiver, function, other, lookup);
}
