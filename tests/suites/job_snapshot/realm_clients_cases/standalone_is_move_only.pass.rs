//@ check-pass
use jillclimb_jobs::Requests;
pub fn transfer(queue:Requests)->Requests {
    let moved = queue;
    moved
}
